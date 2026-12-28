/** The shell's ground (D-123): one mount of the map under each view of `ROOMS`, every way to and off a view, and what is left without a map. */

import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
} from "@testing-library/react";
import { type ComponentType, useEffect, useLayoutEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { OpenFileState } from "@/components/graph-journey/open-file/use-open-file";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { behindRoom } from "@/components/graph-journey/use-room";
import { AppShell } from "@/components/layout/app-shell";
import { PANEL_STRIP_LABEL } from "@/components/layout/panel-strip";
import { useKeptDraft } from "@/lib/kept-drafts";
import { openedLinkStore, openLinkTarget } from "@/lib/links/open-link";
import {
  CONVERSATION_PLACE_ID,
  requestedPlaceStore,
  requestRiverPlace,
  resetRequestedPlaceForTest,
  useRequestedPlace,
} from "@/lib/places/requested-place";
import { isQuiet } from "@/lib/quiet";
import type { RoomGround, RoomOnRiver } from "@/lib/room/ground";
import { clearWindowPlace, readWindowPlace } from "@/lib/room/place-of-window";
import { riverFailureStore, riverGroundStore } from "@/lib/room/river-state";
import { type Rect, type Room, useRoom } from "@/lib/room/room";
import { NOTES_STONES, ROOM_SIZE_COOKIE, readRoomSizesForTest } from "@/lib/room/rooms";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import {
  companionInsideStore,
  openCompanion,
  resetCompanionInsideForTest,
  stoneAnew,
} from "@/lib/stores/companion-inside";
import { homeStore } from "@/lib/stores/home";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { type PrimaryView, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { sideMenuStore } from "@/lib/stores/side-menu";
import { homeVm } from "@/test/home-vm";
import { insideFake } from "../../../dev/companion-inside-fixture";
import { Ground, VIEW_THINKS_MS } from "./ground";

const FACE = { left: 260, top: 160, width: 720, height: 540 };
const map = vi.hoisted(() => ({
  mounts: 0,
  room: null as RoomOnRiver | null,
  rooms: null as RoomGround | null,
  seenWidths: [] as Array<{ view: string; width: number }>,
  throws: false,
  failed: undefined as ((failed: boolean) => void) | undefined,
}));

/** A map that has a stone for whatever stands on it. */
vi.mock("@/lib/contributions/journey-shell", () => ({
  DesktopJourneyView: ({
    room,
    rooms,
    onFailed,
  }: {
    room: RoomOnRiver | null;
    rooms?: RoomGround | null;
    onFailed(failed: boolean): void;
  }) => {
    map.room = room;
    map.rooms = rooms ?? null;
    if (room !== null) map.seenWidths.push({ view: room.view, width: room.width });
    map.failed = onFailed;
    // biome-ignore lint/correctness/useExhaustiveDependencies: report ready once per mock mount, matching JourneyView's RiverReady
    useEffect(() => {
      map.mounts += 1;
      onFailed(false);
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
  Object.assign(map, { mounts: 0, room: null, rooms: null, seenWidths: [] });
  Object.assign(pane, { View: Queue, mounts: 0 });
  kept = [];
  went.mockClear();
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true },
    hydrated: true,
  });
  // The menu is one of the ways to a view here, so it is shown.
  sideMenuStore.setState({ shown: true });
});
afterEach(() => {
  cleanup();
  clearMocks();
  riverFailureStore.getState().setFailed(false);
  riverGroundStore.setState({ search: null });
  clearWindowPlace();
  homeStore.getState().reset();
  resetPanelsStoreForTest();
  primaryViewStore.setState({ view: "inbox" });
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  resetRequestedPlaceForTest();
  resetCompanionInsideForTest();
  // biome-ignore lint/suspicious/noDocumentCookie: clearing cookie state is this test's subject
  document.cookie = `${ROOM_SIZE_COOKIE}=; path=/; max-age=0`;
  readRoomSizesForTest();
});

describe("a view over the map", () => {
  it.each([
    ["beside the side menu", true],
    ["without the side menu, as on a device where nobody chose", false],
  ])("is one mount of the map before, during and after, with the focus back on the row, %s", async (_, shown) => {
    const menu = () => screen.queryByRole("navigation", { name: "Views" }) !== null;
    sideMenuStore.setState({ shown });
    render(<AppShell />);
    go("journey");
    // The map says that its bar stands.
    act(() => riverGroundStore.setState({ search: () => {} }));
    expect(menu()).toBe(shown);
    const row = screen.getByRole("button", { name: "Open Sync" });
    row.focus();
    fireEvent.click(row);
    await inRoom();
    expect(view()).toBe("sync");
    expect(menu()).toBe(shown);
    expect(roomBox()).toHaveStyle({ width: "720px" });
    expect(screen.getByRole("heading", { name: "Sync" })).toHaveFocus();
    fireEvent.keyDown(screen.getByRole("heading", { name: "Sync" }), {
      key: "Escape",
      code: "Escape",
    });
    expect(view()).toBe("journey");
    fireEvent.keyUp(window, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(row).toHaveFocus());
    expect(row.isConnected).toBe(true);
    expect(roomBox()).toBeNull();
    expect(map.mounts).toBe(1);
    expect(menu()).toBe(shown);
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
    capabilitiesStore.setState({
      capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true },
      hydrated: true,
    });
    await opened();
    const keeperbook = screen.getByRole("button", { name: "Keeperbook" });
    keeperbook.focus();
    fireEvent.click(keeperbook);
    expect(view()).toBe("keeperbook");
    expect(kept).toEqual(["the words"]);
    expect(keeperbook).toHaveFocus();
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

  it("lets a superseding setView(RIVER_VIEW, onCommit) replace an earlier pending toMap step while keeping bare setView(RIVER_VIEW) plain (R4)", async () => {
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
    const commits: string[] = [];
    // 1. First onCommit targeting the map (e.g. window.show #1).
    act(() =>
      primaryViewStore.getState().setView("journey" as PrimaryView, () => commits.push("first")),
    );
    // 2. Superseding onCommit targeting the map (e.g. window.show #2 or goBack) replaces #1.
    act(() =>
      primaryViewStore.getState().setView("journey" as PrimaryView, () => commits.push("second")),
    );
    // 3. A bare setView(RIVER_VIEW) without onCommit stays plain and does NOT displace #2.
    act(() => primaryViewStore.getState().setView("journey" as PrimaryView));
    expect(commits).toEqual([]);

    await act(async () => answer(true));
    expect(view()).toBe("journey");
    expect(commits).toEqual(["second"]);
  });

  it("skips onCommit if leaveHiddenView synchronously reverts a target view hidden while holdViewDoor was pending (R4)", async () => {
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
    const committed = vi.fn();
    act(() => primaryViewStore.getState().setView("inbox", committed));
    // Home hides "inbox" before the standing room approves leaving.
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox"] })));
    await act(async () => answer(true));
    // `leaveHiddenView` synchronously reverted the switch back to "sync", so `onCommit` never ran.
    expect(view()).toBe("sync");
    expect(committed).not.toHaveBeenCalled();
  });

  it("defers opener focus until held Escape or Enter is released, and respects intervening focus", async () => {
    render(<AppShell />);
    go("journey");
    const row = screen.getByRole("button", { name: "Open Sync" });
    row.focus();
    fireEvent.click(row);
    await inRoom();

    // 1. Held Escape: repeat stays off the restored row until keyup.
    const heading = screen.getByRole("heading", { name: "Sync" });
    fireEvent.keyDown(heading, { key: "Escape", code: "Escape" });
    expect(view()).toBe("journey");
    await act(async () => {});
    expect(row).not.toHaveFocus();
    fireEvent.keyDown(document.body, { key: "Escape", code: "Escape", repeat: true });
    expect(row).not.toHaveFocus();
    fireEvent.keyUp(window, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(row).toHaveFocus());

    // 2. Held Enter on Back to river: repeat cannot reopen the room before keyup.
    fireEvent.click(row);
    await inRoom();
    const back = screen.getByRole("button", { name: "Back to river" });
    back.focus();
    fireEvent.keyDown(back, { key: "Enter", code: "Enter" });
    fireEvent.click(back);
    expect(view()).toBe("journey");
    await act(async () => {});
    expect(row).not.toHaveFocus();
    fireEvent.keyDown(document.body, { key: "Enter", code: "Enter", repeat: true });
    expect(view()).toBe("journey");
    fireEvent.keyUp(window, { key: "Enter", code: "Enter" });
    await waitFor(() => expect(row).toHaveFocus());

    // 3. Intervening focus change while key is held is never stolen on keyup.
    row.focus();
    fireEvent.click(row);
    await inRoom();
    fireEvent.keyDown(screen.getByRole("heading", { name: "Sync" }), {
      key: "Escape",
      code: "Escape",
    });
    expect(view()).toBe("journey");
    await act(async () => {});
    const flag = screen.getByRole("button", { name: "A flag" });
    flag.focus();
    fireEvent.keyUp(window, { key: "Escape", code: "Escape" });
    await act(async () => {});
    expect(flag).toHaveFocus();

    // 4. Intervening focus moved outside the room BEFORE a pending leave guard
    //    approves (both with closing key still held and after it was released)
    //    is never blurred or stolen by the opener restoration microtask.
    row.focus();
    fireEvent.click(row);
    await inRoom();
    let allowLeave = (_: boolean) => {};
    let offGuard: () => void = () => {};
    act(() => {
      offGuard = room.beforeLeave(
        () =>
          new Promise((done) => {
            allowLeave = done;
          }),
      );
    });
    fireEvent.keyDown(screen.getByRole("heading", { name: "Sync" }), {
      key: "Escape",
      code: "Escape",
    });
    flag.focus();
    expect(flag).toHaveFocus();
    // Guard approves while Escape is still held: flag must NOT be blurred.
    await act(async () => allowLeave(true));
    await act(async () => {});
    expect(view()).toBe("journey");
    expect(flag).toHaveFocus();
    fireEvent.keyUp(window, { key: "Escape", code: "Escape" });
    await act(async () => {});
    expect(flag).toHaveFocus();
    offGuard();

    // Same when Escape was already released before the guard approved.
    row.focus();
    fireEvent.click(row);
    await inRoom();
    act(() => {
      offGuard = room.beforeLeave(
        () =>
          new Promise((done) => {
            allowLeave = done;
          }),
      );
    });
    fireEvent.keyDown(screen.getByRole("heading", { name: "Sync" }), {
      key: "Escape",
      code: "Escape",
    });
    fireEvent.keyUp(window, { key: "Escape", code: "Escape" });
    flag.focus();
    await act(async () => allowLeave(true));
    await act(async () => {});
    expect(view()).toBe("journey");
    expect(flag).toHaveFocus();
    offGuard();
  });

  it("forwards stays through composed room and file doors on veto and supersession", async () => {
    await opened();
    let roomAnswer = (_: boolean) => {};
    let offLeave: () => void = () => {};
    act(() => {
      offLeave = room.beforeLeave(
        () =>
          new Promise((done) => {
            roomAnswer = done;
          }),
      );
    });
    const baseFile = (allowFile: boolean): OpenFileState =>
      ({
        leave: (goNow: () => void, stays?: () => void) => {
          if (allowFile) goNow();
          else stays?.();
        },
        first: (fn: () => void) => fn,
        owns: () => false,
      }) as unknown as OpenFileState;

    // 1. Room vetoes leaving: stays fires once and leaves the room in place.
    requestRiverPlace(CONVERSATION_PLACE_ID);
    const composed1 = behindRoom(baseFile(true), map.room);
    const go1 = vi.fn();
    const stays1 = vi.fn();
    composed1.leave(go1, stays1);
    await act(async () => roomAnswer(false));
    expect(go1).not.toHaveBeenCalled();
    expect(stays1).toHaveBeenCalledTimes(1);

    // 2. Superseding request settles displaced caller once; plain return preserves specific target.
    const displaced = vi.fn();
    const chosen = vi.fn();
    const chosenStays = vi.fn();
    const plainStays = vi.fn();
    map.room?.door.leave(() => {}, displaced);
    map.room?.door.leave(chosen, chosenStays);
    expect(displaced).toHaveBeenCalledTimes(1);
    // Plain return while specific destination is waiting keeps the specific destination.
    (map.room?.door.leave as (go?: () => void, stays?: () => void) => void)(undefined, plainStays);
    expect(plainStays).toHaveBeenCalledTimes(1);
    expect(chosenStays).not.toHaveBeenCalled();
    await act(async () => roomAnswer(true));
    await act(async () => {});
    expect(chosen).toHaveBeenCalledTimes(1);
    expect(chosenStays).not.toHaveBeenCalled();
    offLeave();

    // 3. End-to-end with inside companion enabled and real `useRequestedPlace`
    //    consumer: opening a conversation from a room above an open file arms
    //    `stoneAnew()`, and when the file vetoes leaving, `stays` fires once,
    //    advances `requestedPlaceStore.seq`, and clears `stoneAnew()` so a later
    //    Back restores the kept conversation.
    resetRequestedPlaceForTest();
    capabilitiesStore.setState({
      capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, companionInside: true },
      hydrated: true,
    });
    const fake = insideFake(() => {});
    mockIPC((command, payload) => {
      if (command in fake.handlers) return fake.handlers[command]((payload ?? {}) as never);
      return null;
    });
    fireEvent.click(screen.getByRole("button", { name: "Open Sync" }));
    await inRoom();
    expect(view()).toBe("sync");
    const places = new Map<string, PlaceVm>([
      [CONVERSATION_PLACE_ID, { id: CONVERSATION_PLACE_ID } as PlaceVm],
    ]);
    let resolveFile = (_: boolean) => {};
    const controlledFile: OpenFileState = {
      leave: (goNow: () => void, stays?: () => void) => {
        resolveFile = (allow) => {
          if (allow) goNow();
          else stays?.();
        };
      },
      first: (fn: () => void) => fn,
      owns: () => false,
    } as unknown as OpenFileState;
    const goPlace = vi.fn(
      () =>
        new Promise<boolean>((went) => {
          const composed = behindRoom(controlledFile, map.room);
          composed.leave(
            () => went(true),
            () => went(false),
          );
        }),
    );
    const consumer = renderHook(() => useRequestedPlace(places, goPlace, false));
    // Verify the allowed path first: opening from a room arms `stoneAnew() === true`.
    await act(async () => {
      await openCompanion({ threadId: "t-allow" }, { where: "stone" });
    });
    expect(goPlace).toHaveBeenCalledTimes(1);
    expect(goPlace).toHaveBeenLastCalledWith(CONVERSATION_PLACE_ID);
    await act(async () => resolveFile(true));
    expect(stoneAnew()).toBe(true);

    // Now reopen the room and veto leaving the file: `stays` resolves `goPlace(false)`,
    // advances `seq`, and clears `stoneAnew()` so a later Back restores the kept conversation.
    fireEvent.click(screen.getByRole("button", { name: "Open Sync" }));
    await inRoom();
    expect(view()).toBe("sync");
    const seqBefore = requestedPlaceStore.getState().seq;
    await act(async () => {
      await openCompanion({ threadId: "t-veto" }, { where: "stone" });
    });
    expect(goPlace).toHaveBeenCalledTimes(2);
    expect(requestedPlaceStore.getState()).toEqual({ placeId: null, seq: seqBefore + 1 });
    await act(async () => resolveFile(false));
    expect(requestedPlaceStore.getState()).toEqual({ placeId: null, seq: seqBefore + 2 });
    expect(stoneAnew()).toBe(false);
    consumer.unmount();
  });
});

describe("what stands on the map under a view in full screen", () => {
  it("is led out to where it asks something, and left where it only tells", async () => {
    await opened();
    fireEvent.click(screen.getByRole("button", { name: /^Full screen/ }));
    const covered = await waitFor(() => {
      const box = document.querySelector("[data-covered]");
      expect(box).not.toBeNull();
      return box as HTMLElement;
    });
    const asks = () => {
      let asked: boolean | undefined;
      act(() => {
        asked = map.rooms?.asks?.();
      });
      return asked;
    };
    expect(asks()).toBe(false);
    // As the note on a relationship is.
    const dialog = covered.appendChild(document.createElement("div"));
    dialog.setAttribute("role", "dialog");
    expect(asks()).toBe(false);
    expect(view()).toBe("sync");
    dialog.setAttribute("aria-modal", "true");
    expect(asks()).toBe(true);
    await waitFor(() => expect(view()).toBe("journey"));
    await waitFor(() => expect(dialog).toHaveFocus());
    // In sight it is a dialog like any other.
    expect(asks()).toBe(false);
  });
});

describe("the conversation's stone under a view", () => {
  it("is where it stands again once somebody goes to the map alone, and not to something on it", async () => {
    await opened();
    const stands = () => companionInsideStore.getState().stood;
    companionInsideStore.setState({ onStone: true, stood: "here" });
    act(() => map.room?.door.leave(() => {}));
    await waitFor(() => expect(view()).toBe("journey"));
    expect(stands()).toBe("here");
    go("sync");
    await inRoom();
    act(() => map.room?.door.leave());
    await waitFor(() => expect(view()).toBe("journey"));
    expect(stands()).toBe("stone");
    // By the menu or the palette, and with something the caller does there.
    for (const [then, where] of [
      [undefined, "stone"],
      [() => {}, "here"],
    ] as const) {
      companionInsideStore.setState({ stood: "here" });
      go("sync");
      await inRoom();
      act(() => primaryViewStore.getState().setView(RIVER_VIEW, then));
      await waitFor(() => expect(view()).toBe("journey"));
      expect(stands()).toBe(where);
    }
  });
});

describe("two dialogs that wait on the covered map at once", () => {
  it.each([
    ["the first", 0],
    ["the second", 1],
  ])("lead to the one that is in reach, %s in the page", async (_, answerable) => {
    await opened();
    fireEvent.click(screen.getByRole("button", { name: /^Full screen/ }));
    const covered = await waitFor(() => {
      const box = document.querySelector("[data-covered]");
      expect(box).not.toBeNull();
      return box as HTMLElement;
    });
    const dialogs = [0, 1].map((at) => {
      const held = covered.appendChild(document.createElement("div"));
      // What lies under another dialog is out of reach by itself, and stays so.
      if (at !== answerable) held.setAttribute("inert", "");
      const dialog = held.appendChild(document.createElement("div"));
      dialog.setAttribute("aria-modal", "true");
      return dialog;
    });
    act(() => void map.rooms?.asks?.());
    await waitFor(() => expect(view()).toBe("journey"));
    await waitFor(() => expect(dialogs[answerable]).toHaveFocus());
  });
});

describe("without a map", () => {
  it("draws the view as ever once the map failed, and tries the map again from the River", async () => {
    await opened();
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "there",
    );
    await act(async () => map.failed?.(true));
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "not-here",
    );
    expect(roomBox()).toBeNull();
    expect(screen.queryByRole("region", { name: "River" })).toBeNull();
    expect(screen.getByRole("region", { name: "Queue" })).toBeInTheDocument();
    expect(kept).toEqual(["the words"]);
    go("journey");
    expect(screen.getByRole("region", { name: "River" })).toBeInTheDocument();
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "there",
    );
    go("sync");
    await inRoom();
  });

  it("draws every view as ever where this device's home hides the River", () => {
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["journey"] })));
    render(<AppShell />);
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "not-here",
    );
    go("sync");
    expect(screen.getByRole("region", { name: "Queue" })).toBeInTheDocument();
    expect(document.querySelector('[data-slot="ground"]')).toBeNull();
    expect(map.mounts).toBe(0);
  });

  it("draws a view outside the table without the map", () => {
    capabilitiesStore.setState({
      capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true },
      hydrated: true,
    });
    render(<AppShell />);
    go("journey");
    go("keeperbook");
    expect(document.querySelector('[data-slot="ground"]')).toBeNull();
  });

  it("opens Settings in a room over the River when River is there, and directly without Ground when River is not-here (E02-REQ-01, Story 1.6)", async () => {
    render(<AppShell />);
    go("journey");
    go("settings");
    expect(await screen.findByRole("region", { name: "Settings" })).toBeInTheDocument();
    expect(document.querySelector('[data-slot="ground"]')).not.toBeNull();
    expect(map.room).toMatchObject({ view: "settings", width: 640, prefer: 721, height: 320 });
    expect(map.mounts).toBe(1);

    // When the River fails (riverState === "not-here"), Settings still opens directly without Ground.
    act(() => riverFailureStore.getState().setFailed(true));
    expect(document.querySelector('[data-slot="ground"]')).toBeNull();
    expect(screen.getByRole("region", { name: "Settings" })).toBeInTheDocument();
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

describe("RoomGround bridge for Back and Forward", () => {
  it("checks room availability against ROOMS, capabilities, and home hiddenViews", async () => {
    await opened();
    expect(map.rooms?.isHere("sync")).toBe(true);
    expect(map.rooms?.isHere("files")).toBe(true);
    expect(map.rooms?.isHere("settings")).toBe(true);
    expect(map.rooms?.isHere("keeperbook")).toBe(false);
    expect(map.rooms?.isHere("graph")).toBe(false);

    act(() =>
      capabilitiesStore.getState().applySnapshot({
        ...DEFAULT_CAPABILITIES,
        trayIcon: true,
        graphView: true,
      }),
    );
    expect(map.rooms?.isHere("graph")).toBe(true);

    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["files"] })));
    expect(map.rooms?.isHere("files")).toBe(false);
  });

  it("gates mayLeave and door.open on beforeLeave, keeping view untouched on veto and running leaveKeepingDrafts on approval", async () => {
    await opened();
    let allow = false;
    const guard = vi.fn(async () => allow);
    act(() => void room.beforeLeave(guard));

    const commit = vi.fn();
    const stays = vi.fn();
    await act(async () => map.rooms?.mayLeave(commit, stays));
    expect(guard).toHaveBeenCalledTimes(1);
    expect(commit).not.toHaveBeenCalled();
    expect(stays).toHaveBeenCalledTimes(1);
    expect(view()).toBe("sync");

    const openStays = vi.fn();
    await act(async () => map.room?.door.open?.("files", openStays));
    expect(openStays).toHaveBeenCalledTimes(1);
    expect(view()).toBe("sync");

    allow = true;
    await act(async () => map.room?.door.open?.("files"));
    expect(view()).toBe("files");
    expect(kept).toEqual(["the words"]);
  });

  it("connects Room Alt+Left/Right and mouse 3/4 to walk handlers after room.within, falling back to onLeave when history is empty", async () => {
    await opened();
    let hasBack = true;
    const backStep = vi.fn(() => hasBack);
    const forwardStep = vi.fn();
    act(() => map.rooms?.connect({ back: backStep, forward: forwardStep }));

    let inner = 1;
    act(() => {
      room.within(() => {
        if (inner <= 0) return false;
        inner -= 1;
        return true;
      });
    });

    const heading = screen.getByRole("heading", { name: "Sync" });
    fireEvent.keyDown(heading, { key: "ArrowLeft", altKey: true });
    expect(backStep).not.toHaveBeenCalled();
    expect(view()).toBe("sync");

    fireEvent.keyDown(heading, { key: "ArrowLeft", altKey: true });
    fireEvent.mouseUp(heading, { button: 3 });
    expect(backStep).toHaveBeenCalledTimes(2);
    expect(view()).toBe("sync");

    fireEvent.keyDown(heading, { key: "ArrowRight", altKey: true });
    fireEvent.mouseUp(heading, { button: 4 });
    expect(forwardStep).toHaveBeenCalledTimes(2);

    // When history reports empty (returns false), Back falls back to leaving the room to River.
    hasBack = false;
    fireEvent.keyDown(heading, { key: "ArrowLeft", altKey: true });
    expect(backStep).toHaveBeenCalledTimes(3);
    expect(view()).toBe("journey");
  });

  it("wires room.place(ids) and reportMapPlace into in-memory windowPlaceStore, stripping titles and resetting on view switch", async () => {
    await opened();
    act(() =>
      map.rooms?.reportMapPlace?.({
        focus: "node-work",
        stand: { at: "map" },
        openFile: { domain: "harbor", node: "leaf-9" },
        tops: { entries: 48, matches: 0 },
        bankOffset: 1,
      }),
    );
    act(() =>
      room.place({
        section: "drives",
        scrollTop: 64,
        title: "Private title must be stripped",
        draft: "Private draft must be stripped",
      }),
    );

    expect(map.rooms?.placeOf("sync")).toEqual({ section: "drives", scrollTop: 64 });
    expect(readWindowPlace()).toEqual({
      version: 1,
      focus: "node-work",
      stand: { at: "map" },
      openFile: { domain: "harbor", node: "leaf-9" },
      tops: { entries: 48, matches: 0 },
      bankOffset: 1,
      room: { view: "sync", place: { section: "drives", scrollTop: 64 } },
    });

    // Switching to Files clears Sync's inner place; leaving to River sets room to null.
    go("files");
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
    expect(map.rooms?.placeOf("sync")).toBeUndefined();
    expect(readWindowPlace().room).toEqual({ view: "files" });

    go("journey");
    expect(readWindowPlace().room).toBeNull();
  });

  it("ignores an unmounting Room A calling room.place(null) during Room A -> Room B switch", async () => {
    let syncRoomApi: Room | null = null;
    function SyncWithUnmountReset() {
      const api = useRoom();
      syncRoomApi = api;
      useEffect(() => {
        api.place({ section: "drives" });
        return () => api.place(null);
      }, [api]);
      return <section aria-label="Queue" />;
    }
    pane.View = SyncWithUnmountReset;
    await opened();
    expect(readWindowPlace().room).toEqual({ view: "sync", place: { section: "drives" } });

    // Switch Sync -> Files, and also fire a late stale callback from Sync after unmount.
    go("files");
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
    act(() => {
      syncRoomApi?.place({ section: "stale-sync" });
      syncRoomApi?.place(null);
    });
    expect(readWindowPlace().room).toEqual({ view: "files" });
    expect(map.rooms?.placeOf("sync")).toBeUndefined();
  });

  it("wraps rooms.show in leaveKeepingDrafts outside pass flush and merges live readTops on readWindowPlace()", async () => {
    await opened();
    let liveScroll = { entries: 96, matches: 14 };
    act(() =>
      map.rooms?.connect({
        back: () => false,
        forward: () => {},
        readTops: () => liveScroll,
      }),
    );
    expect(readWindowPlace().tops).toEqual({ entries: 96, matches: 14 });
    liveScroll = { entries: 404, matches: 22 };
    expect(readWindowPlace().tops).toEqual({ entries: 404, matches: 22 });

    // Direct rooms.show (as after an async OpenFile prompt) still keeps the room's drafts via leaveKeepingDrafts.
    expect(kept).toEqual([]);
    act(() => map.rooms?.show("journey"));
    expect(view()).toBe("journey");
    expect(kept).toEqual(["the words"]);

    // Inside mayLeave (already inside pass's flushSync), rooms.show does not trigger nested flushSync.
    go("sync");
    await inRoom();
    kept = [];
    act(() => map.rooms?.mayLeave(() => map.rooms?.show("files")));
    expect(view()).toBe("files");
    expect(kept).toEqual(["the words"]);
  });

  it("ref-counts door.makeWay so overlapping Search and file-leave holds never un-hide the room early", async () => {
    await opened();
    const box = () => roomBox() as HTMLElement;
    expect(box()).not.toHaveAttribute("data-hidden");

    // Hold #1 (e.g. Search unfolded) and Hold #2 (e.g. OpenFile canLeave prompt).
    act(() => map.room?.door.makeWay(true));
    expect(box()).toHaveAttribute("data-hidden");
    act(() => map.room?.door.makeWay(true));
    expect(box()).toHaveAttribute("data-hidden");

    // Releasing Hold #1 keeps the room hidden while Hold #2 is still active.
    act(() => map.room?.door.makeWay(false));
    expect(box()).toHaveAttribute("data-hidden");

    // Releasing Hold #2 restores the room; extra false calls clamp safely at 0.
    act(() => map.room?.door.makeWay(false));
    expect(box()).not.toHaveAttribute("data-hidden");
    act(() => map.room?.door.makeWay(false));
    expect(box()).not.toHaveAttribute("data-hidden");
  });

  it("mirrors Ground's mount lifecycle into riverGroundStore so non-room views keep Linux Alt+1..5 live (B2)", async () => {
    capabilitiesStore.setState({
      capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true },
      hydrated: true,
    });
    expect(riverGroundStore.getState().mounted).toBe(false);
    await opened();
    expect(riverGroundStore.getState().mounted).toBe(true);

    // Settings is a room over the River: Ground stays mounted so Linux Alt+1..5 stay River flags.
    go("settings");
    await screen.findByRole("region", { name: "Settings" });
    expect(riverGroundStore.getState().mounted).toBe(true);

    // Leaving Ground for a non-room view (Keeperbook) unmounts Ground and clears mounted.
    go("keeperbook");
    await waitFor(() => expect(riverGroundStore.getState().mounted).toBe(false));

    // Returning to a room over the River mounts Ground again.
    go("sync");
    await waitFor(() => expect(riverGroundStore.getState().mounted).toBe(true));
  });

  it("deduplicates identical multi-stone faces structurally and clears stones while dynamic need is active", async () => {
    let renders = 0;
    const notesRoom: { current: Room | null } = { current: null };
    function NotesStub() {
      notesRoom.current = useRoom();
      renders += 1;
      return <div data-testid="notes-stub" />;
    }
    primaryViewStore.setState({ view: "notes" });
    render(<Ground view={{ id: "notes", title: "Notes" }} pane={<NotesStub />} />);
    await screen.findByTestId("notes-stub");

    expect(map.room?.stones).toBe(NOTES_STONES);

    const bounds: Rect = { left: 251, top: 182, width: 1076, height: 543 };
    const makeFaces = (): Record<string, Rect> => ({
      rail: { left: 0, top: 0, width: 197, height: 543 },
      list: { left: 249, top: 0, width: 257, height: 543 },
      editor: { left: 558, top: 0, width: 518, height: 543 },
    });

    act(() => map.room?.door.place(bounds, makeFaces()));
    expect(notesRoom.current?.faces).toEqual(makeFaces());
    const afterFirstPlace = renders;

    // Repeated structurally identical `faces` objects (as from standRoom's layout effect)
    // must cause ZERO extra re-renders.
    act(() => {
      map.room?.door.place({ ...bounds }, makeFaces());
      map.room?.door.place({ ...bounds }, makeFaces());
    });
    expect(renders).toBe(afterFirstPlace);

    // Requesting dynamic width (split panels 840 or assistant dock 1136) disables multi-stone
    // tiers cleanly and immediately clears faces passed to Room without waiting for the map.
    act(() => notesRoom.current?.need(840));
    expect(map.room?.width).toBe(840);
    expect(map.room?.stones).toBeUndefined();
    expect(notesRoom.current?.faces).toBeNull();
    act(() => notesRoom.current?.need(1136));
    expect(map.room?.width).toBe(1136);
    expect(map.room?.stones).toBeUndefined();
    expect(notesRoom.current?.faces).toBeNull();
    act(() => notesRoom.current?.need(0));
    expect(map.room?.width).toBe(648);
    expect(map.room?.stones).toBe(NOTES_STONES);
  });

  it("does not restore focus to the opener when leaving a room with an explicit commit callback (M4)", async () => {
    render(<AppShell />);
    go("journey");
    const row = screen.getByRole("button", { name: "Open Sync" });
    row.focus();
    fireEvent.click(row);
    await inRoom();
    expect(view()).toBe("sync");

    // Leaving via an explicit `onCommit` (as openSetting / openProposedTexts do) must NOT call
    // `focusOpener` back onto `row`, so focus stays free for the newly opened stone destination.
    const committed = vi.fn();
    act(() => primaryViewStore.getState().setView(RIVER_VIEW, committed));
    await act(async () => {});
    expect(committed).toHaveBeenCalledTimes(1);
    expect(view()).toBe("journey");
    expect(row).not.toHaveFocus();
  });
});
