/** The real map while a view of keeper's stands over it (D-123): what it tells the room, whose the keys are, and what asks first. */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import RoomOverRiver, { type RoomHandle } from "@/components/room/room";
import { resetCoreClientForTest } from "@/lib/core";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import { leaveKeepingDrafts, useKeptDraft } from "@/lib/kept-drafts";
import { agentShowStore, resetAgentShowForTest } from "@/lib/links/agent-show";
import { agentShown, type WindowShowEvent } from "@/lib/links/agent-show-river";
import { nodeLink } from "@/lib/links/keeper-link";
import { openProposedTexts, openSetting } from "@/lib/open-setting";
import { landOnRiverNodeNow, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import type { RoomDoor, RoomGround, RoomOnRiver, RoomWalkHandlers } from "@/lib/room/ground";
import { type Rect, type Room, useRoom } from "@/lib/room/room";
import {
  NOTES_STONES,
  ROOM_SIZE_COOKIE,
  type RoomView,
  readRoomSizesForTest,
} from "@/lib/room/rooms";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { platformStore } from "@/lib/stores/platform";
import { holdViewDoor, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  proposedTextsStoneStore,
  resetProposedTextsStoneForTest,
} from "@/lib/stores/proposed-texts";
import { settingsStoneStore } from "@/lib/stores/settings-stone";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { itsTurn } from "@/test/letter-turn";
import {
  back,
  crumbs,
  flags,
  forward,
  goTo,
  rig,
  river,
  settle,
  shellWith,
} from "@/test/river-map-rig";
import { RIVER_DRIVES, RIVER_IDS } from "../../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import type { LeafViewerProps } from "../leaf-viewer";
import { FACE_FILTER, FEATURE_STONE, OPEN_FILE, SEARCH_ANSWER } from "../pressed";
import RiverView, { resetFollowedLinksForTest } from "../river-view";
import type { JourneyShell } from "../shell-port";
import type { PlaceVm } from "./contract";

vi.mock("@/lib/files-list-all", () => ({ filesReadonlyListAll: vi.fn() }));

beforeAll(() =>
  Promise.all([FEATURE_STONE, FACE_FILTER, SEARCH_ANSWER, OPEN_FILE].map((part) => part.load())),
);

const linux = platformStore.getState().desktop;
beforeEach(() => {
  platformStore.setState({ desktop: { ...linux, chord: "linux" } as typeof linux });
  for (const [name, size] of [
    ["clientWidth", 1440],
    ["clientHeight", 900],
  ] as const) {
    vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? size : 0;
    });
  }
});
afterEach(() => {
  platformStore.setState({ desktop: linux });
  agentShown.setState({ active: null });
  resetLeafDraftsForTest();
  resetFollowedLinksForTest();
  resetCoreClientForTest();
  // biome-ignore lint/suspicious/noDocumentCookie: clearing room size cookie between tests
  document.cookie = `${ROOM_SIZE_COOKIE}=; path=/; max-age=0`;
  readRoomSizesForTest();
  vi.restoreAllMocks();
});

const door = () => ({
  leave: vi.fn<RoomDoor["leave"]>(),
  back: vi.fn<RoomDoor["back"]>(),
  focus: vi.fn<RoomDoor["focus"]>(),
  owns: vi.fn<RoomDoor["owns"]>(() => false),
  place: vi.fn<RoomDoor["place"]>(),
  makeWay: vi.fn<RoomDoor["makeWay"]>(),
});

async function under(more: Partial<RoomOnRiver> = {}, before = async () => {}) {
  const transport = rig();
  const showing = vi.fn<(ids: readonly string[]) => void>();
  const port = { ...placesPort(placesFixture(0), docFixture(0)), showing };
  const held = door();
  const shell = shellWith(port);
  const element = (room: RoomOnRiver | null) => <RiverView shell={shell} room={room} />;
  const view = render(element(null));
  await screen.findByRole("list", { name: "All drives entries" });
  await before();
  const room: RoomOnRiver = {
    view: "sync",
    title: "Sync",
    width: 640,
    covered: false,
    door: held,
    ...more,
  };
  view.rerender(element(room));
  return {
    door: held,
    transport,
    port,
    showing,
    tell: (next: RoomOnRiver | null) => view.rerender(element(next)),
    room,
  };
}
const flagKey = (from: Element = document.body) =>
  fireEvent.keyDown(from, { key: "2", code: "Digit2", altKey: true });
const roomed = () => document.querySelector("[data-roomed]");

describe("the stone under a view", () => {
  it("tells where the face is, and gives the stone back as it was", async () => {
    const { door, tell } = await under();
    const { left, top, width, height } = door.place.mock.lastCall?.[0] ?? {};
    expect([left, width].map((n) => Math.round(n ?? 0))).toEqual([302, 721]);
    expect(top).toBeGreaterThan(99);
    expect(Math.round(height ?? 0)).toBe(543);
    expect(river()).toHaveAttribute("inert");
    expect(roomed()).not.toBeNull();
    // No companion talk port in this harness: data-room-ask stays off.
    expect(roomed()).not.toHaveAttribute("data-room-ask");
    const stone = river();
    tell(null);
    expect(river()).toBe(stone);
    expect(river()).not.toHaveAttribute("inert");
    expect(roomed()).toBeNull();
  });

  it("says that there is none for a view wider than the map can hold", async () => {
    const { door } = await under({ width: 1100 });
    expect(door.place).toHaveBeenLastCalledWith(null);
    expect(roomed()).toBeNull();
  });

  it("places a preferred 900 px stone on a 1440x900 map for wide two-column views", async () => {
    const { door } = await under({
      view: "inbox",
      title: "Chats",
      width: 768,
      prefer: 900,
      height: 420,
    });
    const face = door.place.mock.lastCall?.[0];
    expect(Math.round(face?.width ?? 0)).toBe(900);
    expect(roomed()).not.toBeNull();
    expect(roomed()).not.toHaveAttribute("data-room-ask");
  });

  it("says that there is none when the map is too short for a two-column height floor", async () => {
    vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? 740 : 0;
    });
    const { door, tell, room } = await under({ width: 768 });
    expect(door.place.mock.lastCall?.[0]).not.toBeNull();
    tell({ ...room, height: 420 });
    expect(door.place).toHaveBeenLastCalledWith(null);
    expect(roomed()).toBeNull();
  });

  it("asks the view to make way while the search unfolds", async () => {
    const { door } = await under();
    const field = screen.getByRole("searchbox", { name: "Search every drive" });
    fireEvent.click(field);
    await waitFor(() => expect(door.makeWay).toHaveBeenLastCalledWith(true));
    expect(door.leave).not.toHaveBeenCalled();
    fireEvent.keyDown(field, { key: "Escape" });
    await waitFor(() => expect(door.makeWay).toHaveBeenLastCalledWith(false));
    expect(door.focus).toHaveBeenCalled();
  });

  it("renders multi-stone rocks at 1440 (3 stones), 1200 (2 stones), falls back at 1000 (1 stone), and restores the river stone on leave", async () => {
    const observers: Array<() => void> = [];
    const OriginalRO = globalThis.ResizeObserver;
    let planeWidth = 1440;
    let planeHeight = 900;
    vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? planeWidth : 0;
    });
    vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? planeHeight : 0;
    });
    globalThis.ResizeObserver = class {
      private cb: ResizeObserverCallback;
      constructor(cb: ResizeObserverCallback) {
        this.cb = cb;
      }
      observe() {
        observers.push(() => this.cb([], this as unknown as ResizeObserver));
      }
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;

    try {
      const { door, tell } = await under({
        view: "notes",
        title: "Notes",
        width: 648,
        height: 320,
        stones: NOTES_STONES,
      });
      // 1440x900: 3 decorative rocks, data-roomed-multi set, bounding-box-local faces reported.
      const css = readFileSync(resolve(__dirname, "./room-stone.css"), "utf8");
      const scrimMatch = css.match(/([^}]+)::before\s*\{\s*visibility:\s*visible;/);
      expect(scrimMatch).not.toBeNull();
      const singleScrimBaseSelector = (scrimMatch?.[1] ?? "").trim();

      expect(roomed()).toHaveAttribute("data-roomed-multi");
      const riverFace = document.querySelector<HTMLElement>('[data-place="river"] > .journey-face');
      expect(riverFace).not.toBeNull();
      // Multi-stone must NOT match the single-stone `visibility: visible` scrim rule across water gaps.
      expect(riverFace?.matches(singleScrimBaseSelector)).toBe(false);
      const list3 = document.querySelector<HTMLElement>(".room-multi-stones");
      expect(list3).not.toBeNull();
      expect(list3).toHaveAttribute("aria-hidden", "true");
      expect(list3).toHaveAttribute("inert");
      expect(
        [...(list3?.querySelectorAll<HTMLElement>("[data-room-stone]") ?? [])].map(
          (el) => el.dataset.roomStone,
        ),
      ).toEqual(["rail", "list", "editor"]);
      const [bounds3, faces3] = door.place.mock.lastCall ?? [];
      expect(bounds3).not.toBeNull();
      expect(Object.keys(faces3 ?? {})).toEqual(["rail", "list", "editor"]);
      expect(faces3?.rail.left).toBe(0);
      expect((faces3?.editor.left ?? 0) + (faces3?.editor.width ?? 0)).toBeCloseTo(
        bounds3?.width ?? 0,
        5,
      );
      expect(river()).toHaveAttribute("inert");

      // 1200x780: drops cleanly to 2 stones (`list`, `editor`).
      planeWidth = 1200;
      planeHeight = 780;
      act(() => {
        for (const notify of observers) notify();
      });
      await waitFor(() =>
        expect(
          [...document.querySelectorAll<HTMLElement>("[data-room-stone]")].map(
            (el) => el.dataset.roomStone,
          ),
        ).toEqual(["list", "editor"]),
      );
      expect(Object.keys(door.place.mock.lastCall?.[1] ?? {})).toEqual(["list", "editor"]);

      // 1000x780: falls back to single stone (no multi-stone rocks, no data-roomed-multi, no faces arg).
      planeWidth = 1000;
      act(() => {
        for (const notify of observers) notify();
      });
      await waitFor(() => expect(document.querySelector(".room-multi-stones")).toBeNull());
      expect(roomed()).not.toHaveAttribute("data-roomed-multi");
      // Single-stone room DOES match the single-stone `visibility: visible` scrim rule.
      expect(riverFace?.matches(singleScrimBaseSelector)).toBe(true);
      expect(door.place.mock.lastCall).toHaveLength(1);
      expect(door.place.mock.lastCall?.[0]).not.toBeNull();

      // Leaving the room removes data-roomed-multi and restores the river stone untouched.
      const stone = river();
      tell(null);
      expect(river()).toBe(stone);
      expect(river()).not.toHaveAttribute("inert");
      expect(roomed()).toBeNull();
    } finally {
      globalThis.ResizeObserver = OriginalRO;
    }
  });
});

describe("what leads somewhere asks the room first", () => {
  it("goes to a flag's place once the view may be left, and not before", async () => {
    const { door } = await under();
    goTo("Messages");
    await waitFor(() => expect(door.leave).toHaveBeenCalled());
    await settle();
    expect(document.querySelector("[data-place-stone]")).toBeNull();
    act(() => door.leave.mock.lastCall?.[0]?.());
    await waitFor(() => expect(document.querySelector("[data-place-stone]")).not.toBeNull());
  });

  it("lets Back step through history and Escape lead off the view, walking nothing under it", async () => {
    const { door } = await under();
    const path = () => screen.getByRole("navigation", { name: "Breadcrumb" }).textContent;
    const before = path();
    expect(before).toMatch(/Sync$/);
    // All drives was visited before Sync opened, so Back names it and goes through door.leave.
    expect(back()).toHaveAccessibleName("Back to All drives");
    fireEvent.keyDown(document.body, { key: "[" });
    await itsTurn();
    expect(door.leave).toHaveBeenCalledOnce();
    const flag = within(flags()).getAllByRole("button")[0];
    fireEvent.keyDown(flag, { key: "Escape" });
    expect(door.back).toHaveBeenCalledOnce();
    for (const key of ["ArrowLeft", "ArrowRight", "ArrowDown"]) fireEvent.keyDown(flag, { key });
    await settle();
    expect(path()).toBe(before);
    fireEvent.click(back());
    expect(door.leave).toHaveBeenCalledTimes(2);
  });

  it("falls back to Back to river when a room opens on cold start with empty history", async () => {
    rig();
    const port = placesPort(placesFixture(0), docFixture(0));
    const held = door();
    const syncRoom: RoomOnRiver = {
      view: "sync",
      title: "Sync",
      width: 640,
      covered: false,
      door: held,
    };
    render(<RiverView shell={shellWith(port)} room={syncRoom} />);
    await screen.findByRole("list", { name: "All drives entries" });
    expect(back()).toHaveAccessibleName("Back to river");
    fireEvent.click(back());
    // It leads to the river, as it says, and is no step inside the view.
    expect(held.leave).toHaveBeenCalledOnce();
    expect(held.back).not.toHaveBeenCalled();
  });
});

describe("what is asked for from outside, or once more", () => {
  const crumbs = () => screen.getByRole("navigation", { name: "Breadcrumb" }).textContent;

  it("shows what an agent shows only once the view may be left", async () => {
    const { door, transport } = await under();
    const asked = () =>
      transport.calls.filter(({ operation }) => operation === "graph.river").length;
    const before = asked();
    const event = {
      seq: 7,
      kind: "node",
      server: RIVER_DRIVES[0].server,
      domain: RIVER_DRIVES[0].domain,
      node: RIVER_IDS.notes,
      by: "mcp",
      bringForward: true,
    } as WindowShowEvent;
    act(() => agentShown.setState({ active: event }));
    await settle();
    expect(door.leave).toHaveBeenCalledOnce();
    expect(asked()).toBe(before);
    act(() => door.leave.mock.lastCall?.[0]?.());
    await waitFor(() => expect(asked()).toBeGreaterThan(before));
  });

  const bar = () => screen.getByRole("searchbox", { name: "Search every drive" });
  const ask = async () => {
    fireEvent.click(bar());
    fireEvent.change(bar(), { target: { value: "notes" } });
    fireEvent.keyDown(bar(), { key: "Enter" });
    await screen.findByRole("list", { name: "Search results" });
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
  };

  it("leads to the answer when the same question is asked again, and not when it is read again", async () => {
    const { door, transport } = await under({}, ask);
    const searches = () =>
      transport.calls.filter(({ operation }) => operation === "graph.search").length;
    const before = searches();
    act(() => transport.emit([], true));
    await waitFor(() => expect(searches()).toBeGreaterThan(before));
    await settle();
    expect(door.leave).not.toHaveBeenCalled();
    fireEvent.click(bar());
    fireEvent.keyDown(bar(), { key: "Enter" });
    await waitFor(() => expect(door.leave).toHaveBeenCalled());
  });

  it("sinks room stones behind an unfolded Search dropdown even when a prior search answer sits underneath", async () => {
    const { door } = await under(
      {
        view: "notes",
        title: "Notes",
        width: 648,
        height: 320,
        stones: NOTES_STONES,
      },
      ask,
    );
    const plane = document.querySelector<HTMLElement>(".journey-plane") as HTMLElement;
    expect(plane).not.toHaveAttribute("data-sunk");
    fireEvent.click(bar());
    await waitFor(() => expect(door.makeWay).toHaveBeenLastCalledWith(true));
    expect(plane).toHaveAttribute("data-sunk");
    fireEvent.keyDown(bar(), { key: "Escape" });
    await waitFor(() => expect(door.makeWay).toHaveBeenLastCalledWith(false));
    expect(plane).not.toHaveAttribute("data-sunk");
  });

  it("leads down from the bar to the answer under the view", async () => {
    const { door, tell } = await under({}, ask);
    fireEvent.click(bar());
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    expect(door.leave).toHaveBeenCalledOnce();
    tell(null);
    act(() => door.leave.mock.lastCall?.[0]?.());
    expect(document.activeElement?.closest("[data-search-answer]")).not.toBeNull();
  });

  it("leaves the view before the stone's own filter opens", async () => {
    const { door, tell } = await under();
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Filter in All drives" }));
    expect(door.leave).toHaveBeenCalledOnce();
    expect(document.querySelector("[data-filter-field]")).toBeNull();
    tell(null);
    act(() => door.leave.mock.lastCall?.[0]?.());
    await waitFor(() => expect(document.querySelector("[data-filter-field]")).toHaveFocus());
    expect(crumbs()).not.toMatch(/Sync/);
  });
});

describe("whose a key is", () => {
  it("has the flags for the map on the stone, in the view and in full screen", async () => {
    const { door, tell, room } = await under();
    flagKey();
    await waitFor(() => expect(door.leave).toHaveBeenCalledTimes(1));
    door.owns.mockReturnValue(true);
    flagKey();
    await waitFor(() => expect(door.leave).toHaveBeenCalledTimes(2));
    door.owns.mockReturnValue(false);
    tell({ ...room, covered: true });
    flagKey();
    await waitFor(() => expect(door.leave).toHaveBeenCalledTimes(3));
  });

  it("pins and walks nothing unseen", async () => {
    const { door, port, tell, room } = await under();
    const change = vi.spyOn(port, "change");
    const keys = ["p", "[", "]", "Home"];
    fireEvent.keyDown(document.body, { key: "p" });
    await itsTurn();
    door.owns.mockReturnValue(true);
    for (const key of keys) fireEvent.keyDown(document.body, { key });
    await itsTurn();
    door.owns.mockReturnValue(false);
    tell({ ...room, covered: true });
    for (const key of keys) fireEvent.keyDown(document.body, { key });
    await itsTurn();
    await settle();
    expect(change).not.toHaveBeenCalled();
    expect(door.leave).not.toHaveBeenCalled();
    expect(door.back).not.toHaveBeenCalled();
  });

  it("adds no page that is pasted while a view stands there", async () => {
    await under();
    const paste = new Event("paste", { bubbles: true, cancelable: true });
    Object.assign(paste, {
      clipboardData: { files: [], getData: () => "https://example.org/page" },
    });
    fireEvent(document.body, paste);
    await settle();
    expect(paste.defaultPrevented).toBe(false);
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});

it("closes a menu of the map's as a view comes to stand, and as it covers the map", async () => {
  const open = async () => {
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    await screen.findByRole("menu", { name: "Map options" });
  };
  const { tell, room } = await under({}, open);
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
  await open();
  tell({ ...room, covered: true });
  await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
  tell(null);
  expect(screen.queryByRole("menu")).toBeNull();
});

it("rests every feature's feed under full screen, and none on the stone", async () => {
  const { showing, tell, room } = await under();
  expect(showing.mock.lastCall?.[0]).toContain("messages");
  tell({ ...room, covered: true });
  expect(showing).toHaveBeenLastCalledWith([]);
  tell(room);
  expect(showing.mock.lastCall?.[0]).toContain("messages");
});

const ROOM_TITLES: Record<string, string> = {
  files: "Files",
  inbox: "Chats",
  sync: "Sync",
  graph: "Graph",
  notes: "Notes",
};

const sameRect = (a: Rect | null | undefined, b: Rect | null): boolean =>
  a === b ||
  (a != null &&
    b !== null &&
    a.left === b.left &&
    a.top === b.top &&
    a.width === b.width &&
    a.height === b.height);

async function enterFolder(name: string) {
  const rowBtn = screen.queryByRole("button", { name: `Enter ${name}` });
  if (rowBtn !== null) {
    fireEvent.click(rowBtn);
  } else {
    const stone = [...document.querySelectorAll('[data-place="right"]')].find(
      (el) => el.querySelector(".journey-title-text")?.textContent === name,
    );
    fireEvent.click(stone?.querySelector("[data-stone-button]") as HTMLElement);
  }
  await screen.findByRole("list", { name: `${name} entries` });
}

/** Real `RiverView` + real `RoomOverRiver` harness wired with `RoomGround` for full Back/Forward testing. */
function renderGroundHarness(
  options: { shellMore?: Partial<JourneyShell>; places?: PlaceVm[]; bindViewDoor?: boolean } = {},
) {
  rig();
  const port = placesPort(options.places ?? placesFixture(0), docFixture(0));
  const shell: JourneyShell = { ...shellWith(port), ...options.shellMore };
  const available = new Set<string>(Object.keys(ROOM_TITLES));
  const keptRoomDrafts: string[] = [];
  const state: {
    view: RoomView | null;
    setView: (next: RoomView | null) => void;
    roomApi: Room | null;
    makesWay: boolean;
    mountRiver: (on: boolean) => void;
  } = {
    view: null,
    setView: () => {},
    roomApi: null,
    makesWay: false,
    mountRiver: () => {},
  };

  function RoomBody({ id }: { id: RoomView }) {
    const api = useRoom();
    state.roomApi = api;
    useKeptDraft(() => {
      keptRoomDrafts.push(id);
      return null;
    });
    return (
      <div data-testid={`pane-${id}`}>
        <button type="button">Inside {ROOM_TITLES[id]}</button>
      </div>
    );
  }

  function Harness() {
    const [active, setActive] = useState<RoomView | null>(null);
    const [face, setFace] = useState<Rect | null | undefined>(undefined);
    const [faces, setFaces] = useState<Readonly<Record<string, Rect>> | null>(null);
    const [covered, setCovered] = useState(false);
    const [makeWayCount, setMakeWayCount] = useState(0);
    const makesWay = makeWayCount > 0;
    const makeWay = useCallback(
      (unfolded: boolean) => setMakeWayCount((n) => (unfolded ? n + 1 : Math.max(0, n - 1))),
      [],
    );
    const [riverMounted, setRiverMounted] = useState(true);
    const roomHandle = useRef<RoomHandle>(null);
    const walkHandlers = useRef<RoomWalkHandlers | null>(null);
    const activeRef = useRef(active);
    activeRef.current = active;
    const inFlush = useRef(false);
    const way = useRef<{ go(): void; stays?: () => void } | null>(null);
    const asking = useRef<object | null>(null);
    state.view = active;
    state.makesWay = makesWay;
    state.mountRiver = setRiverMounted;

    const runKeepingDrafts = useCallback((go: () => void) => {
      if (inFlush.current) {
        go();
        return;
      }
      inFlush.current = true;
      try {
        leaveKeepingDrafts(go, roomHandle.current?.box() ?? undefined);
      } finally {
        inFlush.current = false;
      }
    }, []);

    const passGuard = useCallback(
      (commit: () => void, stays?: () => void) => {
        const displaced = way.current;
        way.current = { go: commit, stays };
        displaced?.stays?.();
        const letGo = () => {
          const taken = way.current;
          way.current = null;
          asking.current = null;
          if (taken !== null) runKeepingDrafts(taken.go);
        };
        if (asking.current !== null) return;
        const mine = {};
        asking.current = mine;
        const asked = roomHandle.current?.ask("leave") ?? null;
        if (asked === null) {
          letGo();
          return;
        }
        void asked.then((may) => {
          if (asking.current !== mine) return;
          if (may) letGo();
          else {
            const refused = way.current;
            way.current = null;
            asking.current = null;
            refused?.stays?.();
          }
        });
      },
      [runKeepingDrafts],
    );

    state.setView = (next) => {
      if (activeRef.current === next) return;
      if (activeRef.current === null) {
        setActive(next);
        return;
      }
      passGuard(() => setActive(next));
    };

    useEffect(() => {
      if (!options.bindViewDoor || active === null) return;
      return holdViewDoor((go, view) => {
        if (view === RIVER_VIEW) {
          passGuard(() => {
            // Mirrors Ground: `go()` commits `primaryViewStore` + `onCommit` synchronously BEFORE
            // React commits `room = null`.
            go();
            setActive(null);
          });
        } else {
          go();
        }
      });
    }, [active, passGuard]);

    const door = useMemo<RoomDoor>(
      () => ({
        leave: (go, stays) =>
          passGuard(() => {
            setActive(null);
            queueMicrotask(() => go?.());
          }, stays),
        open: (target, stays) => passGuard(() => setActive(target as RoomView), stays),
        within: () => roomHandle.current?.within() ?? false,
        back: () => {
          if (roomHandle.current === null) setActive(null);
          else roomHandle.current.back();
        },
        focus: () => roomHandle.current?.focus(),
        owns: (event) => roomHandle.current?.owns(event) ?? false,
        place: (next, nextFaces = null) => {
          setFace((was) => (sameRect(was, next) ? was : next));
          setFaces((was) => {
            if (was === nextFaces) return was;
            if (was === null || nextFaces === null) return nextFaces;
            const a = Object.keys(was);
            const b = Object.keys(nextFaces);
            if (
              a.length === b.length &&
              a.every((k) => b.includes(k) && sameRect(was[k], nextFaces[k]))
            )
              return was;
            return nextFaces;
          });
        },
        makeWay,
      }),
      [passGuard, makeWay],
    );

    const rooms = useMemo<RoomGround>(
      () => ({
        isHere: (v) => available.has(v),
        mayLeave: (commit, stays) => {
          if (activeRef.current === null) commit();
          else passGuard(commit, stays);
        },
        show: (target) => {
          const switchView = () => setActive(target === "journey" ? null : (target as RoomView));
          if (activeRef.current !== null) runKeepingDrafts(switchView);
          else switchView();
        },
        placeOf: () => undefined,
        connect: (handlers) => {
          walkHandlers.current = handlers;
        },
      }),
      [passGuard, runKeepingDrafts],
    );

    const onRiver = useMemo<RoomOnRiver | null>(
      () =>
        active === null
          ? null
          : {
              view: active,
              title: ROOM_TITLES[active],
              width: active === "notes" ? 648 : 640,
              ...(active === "notes" ? { height: 320, stones: NOTES_STONES } : {}),
              covered,
              door,
            },
      [active, covered, door],
    );

    return (
      <div className="relative flex">
        {riverMounted && (
          <div className={covered ? "invisible" : ""} inert={covered}>
            <RiverView shell={shell} room={onRiver} rooms={rooms} />
          </div>
        )}
        {active !== null && (
          <RoomOverRiver
            key={active}
            view={active}
            title={ROOM_TITLES[active]}
            face={face}
            faces={active === "notes" ? faces : null}
            makesWay={makesWay}
            handle={roomHandle}
            onLeave={() => passGuard(() => setActive(null))}
            onBack={() => {
              if (!walkHandlers.current?.back()) passGuard(() => setActive(null));
            }}
            onForward={() => walkHandlers.current?.forward()}
            onSize={(size) => setCovered(size === "full")}
            onNeed={() => {}}
          >
            <RoomBody id={active} />
          </RoomOverRiver>
        )}
      </div>
    );
  }

  const rendered = render(<Harness />);
  return {
    rendered,
    port,
    available,
    keptRoomDrafts,
    state,
    openView: (next: RoomView | null) => act(() => state.setView(next)),
  };
}

describe("room visits in Back and Forward", () => {
  it("walks Map -> Files -> Chats -> Back -> Back -> Forward -> Forward, keeping map filter and row", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    await enterFolder("Notes");
    // Open stone filter on Notes so we verify map state returns verbatim.
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    fireEvent.change(await screen.findByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "jour" },
    });
    await screen.findByRole("list", { name: "Notes filter results" });

    h.openView("files");
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
    expect(back()).toHaveAccessibleName("Back to Notes");
    expect(forward()).toBeDisabled();

    h.openView("inbox");
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    expect(back()).toHaveAccessibleName("Back to Files");
    expect(forward()).toBeDisabled();

    // Back #1: Chats -> Files.
    fireEvent.click(back());
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
    expect(back()).toHaveAccessibleName("Back to Notes");
    expect(forward()).toHaveAccessibleName("Forward to Chats");

    // Back #2: Files -> Map (Notes with filter intact).
    fireEvent.click(back());
    await waitFor(() => expect(screen.queryByRole("region", { name: "Files" })).toBeNull());
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(await screen.findByRole("textbox", { name: "Filter Notes" })).toHaveValue("jour");
    expect(forward()).toHaveAccessibleName("Forward to Files");

    // Forward #1: Map -> Files.
    fireEvent.click(forward());
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
    expect(forward()).toHaveAccessibleName("Forward to Chats");

    // Forward #2: Files -> Chats.
    fireEvent.click(forward());
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    expect(forward()).toBeDisabled();
  });

  it("keeps an open file and its unsaved draft mounted untouched across Map -> Files -> Chats -> Back -> Back -> Forward", async () => {
    let viewerMounts = 0;
    const canLeave = vi.fn(async () => false);
    function DraftViewer({ frame }: LeafViewerProps) {
      const [draft, setDraft] = useState("unsaved draft");
      useEffect(() => {
        viewerMounts += 1;
        frame?.say({ canLeave });
      }, [frame]);
      return (
        <div data-testid="draft-file">
          <input aria-label="File draft" value={draft} onChange={(e) => setDraft(e.target.value)} />
        </div>
      );
    }

    const h = renderGroundHarness({ shellMore: { LeafViewer: DraftViewer } });
    await screen.findByRole("list", { name: "All drives entries" });
    for (const folder of ["Notes", "Journal", "2026"]) await enterFolder(folder);
    const fileRow = document.querySelector<HTMLElement>(
      `.journey-face [data-row="${RIVER_IDS.harborWalk}"]`,
    ) as HTMLElement;
    fireEvent.doubleClick(fileRow);
    const draftInput = await screen.findByRole("textbox", { name: "File draft" });
    fireEvent.change(draftInput, { target: { value: "still editing" } });
    expect(viewerMounts).toBe(1);

    // Open Files then Chats over the open file.
    h.openView("files");
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
    h.openView("inbox");
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    // Back tooltip shows static room title "Files", never the open file's title.
    expect(back()).toHaveAccessibleName("Back to Files");

    // Back -> Files -> Back -> Map (file still mounted with unsaved draft, mount count still 1!).
    fireEvent.click(back());
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
    expect(viewerMounts).toBe(1);

    fireEvent.click(back());
    await waitFor(() => expect(screen.queryByRole("region", { name: "Files" })).toBeNull());
    expect(screen.getByRole("textbox", { name: "File draft" })).toHaveValue("still editing");
    expect(viewerMounts).toBe(1);

    // Forward back to Files leaves the open file mounted and NEVER asks canLeave.
    fireEvent.click(forward());
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
    expect(canLeave).not.toHaveBeenCalled();
    expect(viewerMounts).toBe(1);
  });

  it("goes directly to Map on Back to river and stone Escape, pushing Chats onto back so Back returns to Chats", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    await enterFolder("Notes");

    h.openView("files");
    await screen.findByRole("region", { name: "Files" });
    h.openView("inbox");
    await screen.findByRole("region", { name: "Chats" });

    fireEvent.click(screen.getByRole("button", { name: "Back to river" }));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Chats" })).toBeNull());
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(back()).toHaveAccessibleName("Back to Chats");
    expect(forward()).toBeDisabled();

    // Pressing Back from Map returns to Chats.
    fireEvent.click(back());
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();

    // Unused Escape on the stone also leads straight to Map (not Files).
    const heading = screen.getByRole("heading", { name: "Chats" });
    heading.focus();
    fireEvent.keyDown(heading, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("region", { name: "Chats" })).toBeNull());
    expect(crumbs()).toEqual(["All drives", "Notes"]);
  });

  it("never alters Back or Forward when resizing stone <-> full inside a room", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    h.openView("files");
    await screen.findByRole("region", { name: "Files" });
    h.openView("inbox");
    await screen.findByRole("region", { name: "Chats" });
    fireEvent.click(back());
    await screen.findByRole("region", { name: "Files" });
    expect(back()).toHaveAccessibleName("Back to All drives");
    expect(forward()).toHaveAccessibleName("Forward to Chats");

    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    fireEvent.click(screen.getByRole("button", { name: "Back to the stone" }));
    expect(back()).toHaveAccessibleName("Back to All drives");
    expect(forward()).toHaveAccessibleName("Forward to Chats");
  });

  it("mutates neither visits nor view when beforeLeave refuses Back, Forward, or room switch", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    h.openView("files");
    await screen.findByRole("region", { name: "Files" });
    h.openView("inbox");
    await screen.findByRole("region", { name: "Chats" });

    let allow = false;
    const guard = vi.fn(async () => allow);
    act(() => void h.state.roomApi?.beforeLeave(guard));

    // Refused Back leaves Chats open and Back still pointing to Files.
    await act(async () => void fireEvent.click(back()));
    expect(guard).toHaveBeenCalledTimes(1);
    expect(h.state.view).toBe("inbox");
    expect(back()).toHaveAccessibleName("Back to Files");
    expect(forward()).toBeDisabled();

    // Refused switch to Sync leaves Chats open and history untouched.
    await act(async () => void h.state.setView("sync"));
    expect(guard).toHaveBeenCalledTimes(2);
    expect(h.state.view).toBe("inbox");
    expect(back()).toHaveAccessibleName("Back to Files");
    expect(forward()).toBeDisabled();

    // Approving lets Back step cleanly to Files with Chats on Forward.
    allow = true;
    await act(async () => void fireEvent.click(back()));
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
    expect(forward()).toHaveAccessibleName("Forward to Chats");

    // Refused Forward in Files leaves Files open and Forward still pointing to Chats.
    allow = false;
    const filesGuard = vi.fn(async () => allow);
    act(() => void h.state.roomApi?.beforeLeave(filesGuard));
    await act(async () => void fireEvent.click(forward()));
    expect(filesGuard).toHaveBeenCalledTimes(1);
    expect(h.state.view).toBe("files");
    expect(forward()).toHaveAccessibleName("Forward to Chats");
  });

  it("skips an unavailable room in Back and Forward via passOver with a polite notice", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    await enterFolder("Notes");
    h.openView("graph");
    await screen.findByRole("region", { name: "Graph" });
    h.openView("inbox");
    await screen.findByRole("region", { name: "Chats" });

    // Hide/disable Graph before pressing Back from Chats.
    h.available.delete("graph");
    fireEvent.click(back());
    await waitFor(() => expect(screen.queryByRole("region", { name: "Chats" })).toBeNull());
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(screen.getByRole("alert")).toHaveTextContent("Graph is not here now.");
    expect(forward()).toHaveAccessibleName("Forward to Chats");

    // Forward skips nothing left of Graph and lands directly on Chats.
    fireEvent.click(forward());
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
  });

  it("runs room.within before history Back from both Alt+Left/mouse 3 and the map Back arrow", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    h.openView("files");
    await screen.findByRole("region", { name: "Files" });
    h.openView("inbox");
    await screen.findByRole("region", { name: "Chats" });

    let steps = 2;
    act(() => {
      h.state.roomApi?.within(() => {
        if (steps <= 0) return false;
        steps -= 1;
        return true;
      });
    });

    // First Back (map arrow) runs inner step #1, stays in Chats.
    fireEvent.click(back());
    expect(h.state.view).toBe("inbox");
    expect(steps).toBe(1);

    // Second Back (Alt+Left inside room) runs inner step #2, stays in Chats.
    fireEvent.keyDown(screen.getByRole("heading", { name: "Chats" }), {
      key: "ArrowLeft",
      altKey: true,
    });
    expect(h.state.view).toBe("inbox");
    expect(steps).toBe(0);

    // Third Back (mouse button 3 inside room) now steps history to Files.
    fireEvent.mouseUp(screen.getByRole("heading", { name: "Chats" }), { button: 3 });
    expect(await screen.findByRole("region", { name: "Files" })).toBeInTheDocument();
  });

  it("executes strictly ONE step on Alt+Left/Right and mouse 3/4 inside room, on river beside stone, and in full screen", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    h.openView("files");
    await screen.findByRole("region", { name: "Files" });
    h.openView("inbox");
    await screen.findByRole("region", { name: "Chats" });
    h.openView("sync");
    await screen.findByRole("region", { name: "Sync" });

    // 1. Inside the room (on stone): Sync -> Chats (NOT Files!), then Chats -> Sync.
    const syncHeading = screen.getByRole("heading", { name: "Sync" });
    syncHeading.focus();
    fireEvent.keyDown(syncHeading, { key: "ArrowLeft", altKey: true });
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    expect(h.state.view).toBe("inbox");

    const chatsHeading = screen.getByRole("heading", { name: "Chats" });
    chatsHeading.focus();
    fireEvent.keyDown(chatsHeading, { key: "ArrowRight", altKey: true });
    expect(await screen.findByRole("region", { name: "Sync" })).toBeInTheDocument();
    expect(h.state.view).toBe("sync");

    fireEvent.mouseUp(screen.getByRole("heading", { name: "Sync" }), { button: 3 });
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    fireEvent.mouseUp(screen.getByRole("heading", { name: "Chats" }), { button: 4 });
    expect(await screen.findByRole("region", { name: "Sync" })).toBeInTheDocument();

    // 2. On the river beside the stone (room on stone): strictly ONE step each way.
    const flagBtn = within(flags()).getAllByRole("button")[0];
    flagBtn.focus();
    fireEvent.keyDown(flagBtn, { key: "ArrowLeft", altKey: true });
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();

    flagBtn.focus();
    fireEvent.keyDown(flagBtn, { key: "ArrowRight", altKey: true });
    expect(await screen.findByRole("region", { name: "Sync" })).toBeInTheDocument();

    const riverSection = document.querySelector(".journey-view") as HTMLElement;
    fireEvent.mouseUp(riverSection, { button: 3 });
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    fireEvent.mouseUp(riverSection, { button: 4 });
    expect(await screen.findByRole("region", { name: "Sync" })).toBeInTheDocument();

    // Focus nowhere (document.body) while on stone: strictly ONE step.
    (document.activeElement as HTMLElement | null)?.blur();
    fireEvent.keyDown(document.body, { key: "ArrowLeft", altKey: true });
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    (document.activeElement as HTMLElement | null)?.blur();
    fireEvent.keyDown(document.body, { key: "ArrowRight", altKey: true });
    expect(await screen.findByRole("region", { name: "Sync" })).toBeInTheDocument();

    // 3. In full screen (covered = true): strictly ONE step each way (inside room AND focus nowhere).
    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    expect(document.querySelector(".room")).toHaveAttribute("data-size", "full");

    fireEvent.keyDown(screen.getByRole("heading", { name: "Sync" }), {
      key: "ArrowLeft",
      altKey: true,
    });
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Full screen" }));
    fireEvent.keyDown(screen.getByRole("heading", { name: "Chats" }), {
      key: "ArrowRight",
      altKey: true,
    });
    expect(await screen.findByRole("region", { name: "Sync" })).toBeInTheDocument();

    fireEvent.mouseUp(screen.getByRole("heading", { name: "Sync" }), { button: 3 });
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    fireEvent.mouseUp(screen.getByRole("heading", { name: "Chats" }), { button: 4 });
    expect(await screen.findByRole("region", { name: "Sync" })).toBeInTheDocument();

    // Focus nowhere in full screen: strictly ONE step.
    (document.activeElement as HTMLElement | null)?.blur();
    fireEvent.keyDown(document.body, { key: "ArrowLeft", altKey: true });
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
  });

  it("steps from a room to a map flag without inserting the hidden underlying stone between them", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    await enterFolder("Notes");
    h.openView("sync");
    await screen.findByRole("region", { name: "Sync" });

    goTo("Messages");
    await waitFor(() => expect(screen.queryByRole("region", { name: "Sync" })).toBeNull());
    await screen.findByRole("heading", { name: "Messages" });
    expect(back()).toHaveAccessibleName("Back to Sync");

    fireEvent.click(back());
    expect(await screen.findByRole("region", { name: "Sync" })).toBeInTheDocument();
    expect(back()).toHaveAccessibleName("Back to Notes");
  });

  it("steps from a room to what was asked for from outside, without the stone under the room between them", async () => {
    resetRequestedPlaceForTest();
    capabilitiesStore
      .getState()
      .applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true });
    const h = renderGroundHarness({ bindViewDoor: true });
    const land = async (id: string, onArrive = vi.fn()) => {
      act(() => void landOnRiverNodeNow(nodeLink("tgdrive", id), { onArrive }));
      await waitFor(() => expect(onArrive).toHaveBeenCalledOnce());
    };
    const room = async () => {
      primaryViewStore.setState({ view: "notes" });
      h.openView("notes");
      await screen.findByRole("region", { name: "Notes" });
    };
    try {
      await screen.findByRole("list", { name: "All drives entries" });
      await enterFolder("Agents");
      await room();
      await land(RIVER_IDS.sessions);
      await screen.findByRole("list", { name: "Session records entries" });
      expect(back()).toHaveAccessibleName("Back to Notes");
      fireEvent.click(back());
      expect(await screen.findByRole("region", { name: "Notes" })).toBeInTheDocument();
      expect(back()).toHaveAccessibleName("Back to Agents");

      // Led to the stone that was under it, they stand there: what is asked next leaves it as a visit.
      primaryViewStore.setState({ view: "notes" });
      await land(RIVER_IDS.sessions);
      expect(back()).toHaveAccessibleName("Back to Notes");
      await land(RIVER_IDS.agents);
      await screen.findByRole("list", { name: "Agents entries" });
      expect(back()).toHaveAccessibleName("Back to Session records");
    } finally {
      resetRequestedPlaceForTest();
    }
  });

  it("fires canLeave and keeps room drafts when jumping from Files over unsaved file A to Map (no file), including across unavailable places", async () => {
    let resolveFileLeave: ((allow: boolean) => void) | null = null;
    const canLeave = vi.fn(
      () =>
        new Promise<boolean>((done) => {
          resolveFileLeave = done;
        }),
    );
    function DraftViewer({ frame }: LeafViewerProps) {
      useEffect(() => {
        frame?.say({ canLeave });
      }, [frame]);
      return <div data-testid="draft-file">Unsaved file</div>;
    }

    const h = renderGroundHarness({ shellMore: { LeafViewer: DraftViewer } });
    await screen.findByRole("list", { name: "All drives entries" });
    for (const folder of ["Notes", "Journal", "2026"]) await enterFolder(folder);
    const fileRow = document.querySelector<HTMLElement>(
      `.journey-face [data-row="${RIVER_IDS.harborWalk}"]`,
    ) as HTMLElement;
    fireEvent.doubleClick(fileRow);
    await screen.findByTestId("draft-file");

    // 1. Map (no file) -> Map (file A, canLeave=false) -> Files -> Back (Map file A: NO canLeave) -> Back (Map no file: canLeave FIRES!).
    h.openView("files");
    await screen.findByRole("region", { name: "Files" });
    fireEvent.click(back());
    await waitFor(() => expect(screen.queryByRole("region", { name: "Files" })).toBeNull());
    expect(canLeave).not.toHaveBeenCalled();

    // Stepping off file A to 2026 (no file) fires canLeave; refusing keeps file A open.
    fireEvent.click(back());
    await waitFor(() => expect(canLeave).toHaveBeenCalledTimes(1));
    await act(async () => resolveFileLeave?.(false));
    expect(screen.getByTestId("draft-file")).toBeInTheDocument();

    // 2. From Files -> Places behind -> 2026 (no file): hides Files via makeWay while file prompt awaits;
    //    refusing restores Files untouched; approving unmounts Files inside leaveKeepingDrafts!
    h.openView("files");
    await screen.findByRole("region", { name: "Files" });
    h.keptRoomDrafts.length = 0;

    fireEvent.click(await screen.findByRole("button", { name: "Places behind" }));
    const items = await screen.findAllByRole("menuitem");
    const yearItem = items.find(
      (el) => el.textContent?.startsWith("2026") && el.textContent.includes(", Folder"),
    ) as HTMLElement;
    fireEvent.click(yearItem);

    // Room temporarily makes way while OpenFile's async canLeave prompt awaits.
    await waitFor(() => expect(canLeave).toHaveBeenCalledTimes(2));
    expect(h.state.makesWay).toBe(true);
    expect(h.state.view).toBe("files");

    // Refusing ("Keep editing") restores Files cleanly with neither view nor visits changed.
    await act(async () => resolveFileLeave?.(false));
    expect(h.state.makesWay).toBe(false);
    expect(h.state.view).toBe("files");
    expect(screen.getByTestId("draft-file")).toBeInTheDocument();

    // Retrying and approving closes Files inside leaveKeepingDrafts (preserving drafts) and lands on 2026 without file A.
    fireEvent.click(screen.getByRole("button", { name: "Places behind" }));
    const retryItems = await screen.findAllByRole("menuitem");
    fireEvent.click(
      retryItems.find(
        (el) => el.textContent?.startsWith("2026") && el.textContent.includes(", Folder"),
      ) as HTMLElement,
    );
    await waitFor(() => expect(canLeave).toHaveBeenCalledTimes(3));
    await act(async () => resolveFileLeave?.(true));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Files" })).toBeNull());
    await waitFor(() => expect(screen.queryByTestId("draft-file")).toBeNull());
    expect(h.state.makesWay).toBe(false);
    expect(h.keptRoomDrafts).toContain("files");
  });

  it("still runs canLeave when passOver skips an unavailable place onto a map visit without the open file", async () => {
    const canLeave = vi.fn(async () => false);
    function DraftViewer({ frame }: LeafViewerProps) {
      useEffect(() => {
        frame?.say({ canLeave });
      }, [frame]);
      return <div data-testid="draft-file">Unsaved file</div>;
    }

    const h = renderGroundHarness({ shellMore: { LeafViewer: DraftViewer } });
    await screen.findByRole("list", { name: "All drives entries" });
    await enterFolder("Notes");
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    // From Messages over Notes, jump to All drives (pushes Messages onto visits.back), then walk to 2026 and open file A.
    fireEvent.click(screen.getByRole("button", { name: "All drives" }));
    await screen.findByRole("list", { name: "All drives entries" });
    for (const folder of ["Notes", "Journal", "2026"]) await enterFolder(folder);
    const fileRow = document.querySelector<HTMLElement>(
      `.journey-face [data-row="${RIVER_IDS.harborWalk}"]`,
    ) as HTMLElement;
    fireEvent.doubleClick(fileRow);
    await screen.findByTestId("draft-file");

    // Hide Messages and jump straight to Messages from Places behind:
    // lookahead skips gone Messages onto Notes (which closes file A), so canLeave MUST fire!
    act(() => h.port.publish(h.port.feeds.get().filter(({ id }) => id !== "messages")));
    fireEvent.click(await screen.findByRole("button", { name: "Places behind" }));
    const items = await screen.findAllByRole("menuitem");
    const messagesItem = items.find((el) =>
      el.textContent?.startsWith("Messages, Feature"),
    ) as HTMLElement;
    fireEvent.click(messagesItem);
    await waitFor(() => expect(canLeave).toHaveBeenCalledTimes(1));
    expect(screen.getByTestId("draft-file")).toBeInTheDocument();
  });

  it("preserves room visits cleanly across RiverView unmount/remount (Settings -> River and under='unmounted')", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    await enterFolder("Notes");
    h.openView("files");
    await screen.findByRole("region", { name: "Files" });

    // 1. Unmount RiverView while Files is open (as when switching to Settings), then remount on River (room = null).
    act(() => {
      h.state.mountRiver(false);
      h.state.setView(null);
    });
    act(() => h.state.mountRiver(true));
    await screen.findByRole("list", { name: "All drives entries" });
    // Must stay on River (NOT bounce back into Files), with Files on Back!
    expect(h.state.view).toBeNull();
    expect(back()).toHaveAccessibleName("Back to Files");

    // 2. Re-open Sync, unmount and remount RiverView while Sync stays open (as with under="unmounted").
    h.openView("sync");
    await screen.findByRole("region", { name: "Sync" });
    expect(back()).toHaveAccessibleName("Back to All drives");
    act(() => h.state.mountRiver(false));
    act(() => h.state.mountRiver(true));
    await screen.findByRole("list", { name: "All drives entries" });
    expect(h.state.view).toBe("sync");
    expect(back()).toHaveAccessibleName("Back to All drives");
  });

  it("keeps hidden underlying stone out of visits on displaced async beforeLeave flags, top-bar Search, and agentShown", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    await enterFolder("Notes");
    h.openView("sync");
    await screen.findByRole("region", { name: "Sync" });

    // 1. Displaced async beforeLeave: Flag #1 then Flag #2 while Sync's beforeLeave is pending.
    let resolveGuard: ((allow: boolean) => void) | null = null;
    act(
      () =>
        void h.state.roomApi?.beforeLeave(
          () =>
            new Promise<boolean>((done) => {
              resolveGuard = done;
            }),
        ),
    );
    goTo("Messages");
    await settle();
    goTo("Notifications");
    await settle();
    await act(async () => resolveGuard?.(true));
    await screen.findByRole("heading", { name: "Notifications" });
    expect(back()).toHaveAccessibleName("Back to Sync");

    // 2. Top-bar Search from inside Sync: Back from the search answer returns straight to Sync (NOT Notes!).
    fireEvent.click(back());
    await screen.findByRole("region", { name: "Sync" });
    const bar = screen.getByRole("searchbox", { name: "Search every drive" });
    fireEvent.click(bar);
    fireEvent.change(bar, { target: { value: "harbor" } });
    fireEvent.keyDown(bar, { key: "Enter" });
    await screen.findByRole("list", { name: "Search results" });
    await waitFor(() => expect(screen.queryByRole("region", { name: "Sync" })).toBeNull());
    expect(back()).toHaveAccessibleName("Back to Sync");

    // 3. agentShown while in Sync (node and search): Back returns straight to Sync (NOT Notes!).
    fireEvent.click(back());
    await screen.findByRole("region", { name: "Sync" });
    const event = {
      seq: 9,
      kind: "node",
      server: RIVER_DRIVES[0].server,
      domain: RIVER_DRIVES[0].domain,
      node: RIVER_IDS.journal,
      by: "mcp",
      bringForward: true,
    } as WindowShowEvent;
    act(() => agentShown.setState({ active: event }));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Sync" })).toBeNull());
    await screen.findByRole("list", { name: "Journal entries" });
    expect(back()).toHaveAccessibleName("Back to Sync");

    // 4. agentShown kind="search" from Sync: Back from the search answer returns straight to Sync (NOT Journal!).
    fireEvent.click(back());
    await screen.findByRole("region", { name: "Sync" });
    const searchEvent = {
      seq: 10,
      kind: "search",
      server: RIVER_DRIVES[0].server,
      domain: RIVER_DRIVES[0].domain,
      query: "harbor",
      by: "mcp",
      bringForward: true,
    } as WindowShowEvent;
    act(() => agentShown.setState({ active: searchEvent }));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Sync" })).toBeNull());
    await screen.findByRole("list", { name: "Search results" });
    expect(back()).toHaveAccessibleName("Back to Sync");

    // 5. Top-bar Search resolving BEFORE async beforeLeave vetoes: visits.back & forward stay untouched!
    fireEvent.click(back());
    await screen.findByRole("region", { name: "Sync" });
    expect(back()).toHaveAccessibleName("Back to Notes");
    expect(forward()).toHaveAccessibleName("Forward to “harbor”");
    let resolveSearchVeto: ((allow: boolean) => void) | null = null;
    act(
      () =>
        void h.state.roomApi?.beforeLeave(
          () =>
            new Promise<boolean>((done) => {
              resolveSearchVeto = done;
            }),
        ),
    );
    const searchInput = screen.getByRole("searchbox", { name: "Search every drive" });
    fireEvent.click(searchInput);
    fireEvent.change(searchInput, { target: { value: "lantern" } });
    fireEvent.keyDown(searchInput, { key: "Enter" });
    await settle();
    await act(async () => resolveSearchVeto?.(false));
    expect(h.state.view).toBe("sync");
    expect(back()).toHaveAccessibleName("Back to Notes");
    expect(forward()).toHaveAccessibleName("Forward to “harbor”");
  });

  it("keeps the room hidden across overlapping Search/canLeave holds and displaced Back steps", async () => {
    const pendingLeaves: Array<(allow: boolean) => void> = [];
    const canLeave = vi.fn(
      () =>
        new Promise<boolean>((done) => {
          pendingLeaves.push(done);
        }),
    );
    function DraftViewer({ frame }: LeafViewerProps) {
      useEffect(() => {
        frame?.say({ canLeave });
      }, [frame]);
      return <div data-testid="draft-file">Unsaved file</div>;
    }

    const h = renderGroundHarness({ shellMore: { LeafViewer: DraftViewer } });
    await screen.findByRole("list", { name: "All drives entries" });
    for (const folder of ["Notes", "Journal", "2026"]) await enterFolder(folder);
    const fileRow = document.querySelector<HTMLElement>(
      `.journey-face [data-row="${RIVER_IDS.harborWalk}"]`,
    ) as HTMLElement;
    fireEvent.doubleClick(fileRow);
    await screen.findByTestId("draft-file");

    h.openView("files");
    await screen.findByRole("region", { name: "Files" });

    // Start Call #1 to 2026 (no file): makesWay becomes true while canLeave awaits.
    fireEvent.click(await screen.findByRole("button", { name: "Places behind" }));
    let items = await screen.findAllByRole("menuitem");
    fireEvent.click(
      items.find(
        (el) => el.textContent?.startsWith("2026") && el.textContent.includes(", Folder"),
      ) as HTMLElement,
    );
    await waitFor(() => expect(canLeave).toHaveBeenCalledTimes(1));
    expect(h.state.makesWay).toBe(true);

    // Unfold and fold Search bar while canLeave #1 is still waiting: room must stay hidden!
    const searchInput = screen.getByRole("searchbox", { name: "Search every drive" });
    fireEvent.click(searchInput);
    expect(h.state.makesWay).toBe(true);
    fireEvent.keyDown(searchInput, { key: "Escape" });
    expect(h.state.makesWay).toBe(true);

    // Displace Call #1 with Call #2 to Journal (also no file): OpenFile reuses the in-flight
    // canLeave promise and invokes Call #1's displaced `not` (restoreRoom1), which must NOT un-hide Call #2!
    fireEvent.click(screen.getByRole("button", { name: "Places behind" }));
    items = await screen.findAllByRole("menuitem");
    fireEvent.click(
      items.find(
        (el) => el.textContent?.startsWith("Journal") && el.textContent.includes(", Folder"),
      ) as HTMLElement,
    );
    await settle();
    expect(canLeave).toHaveBeenCalledTimes(1);
    expect(h.state.makesWay).toBe(true);

    // Refusing the shared in-flight prompt fires Call #2's restoreRoom2 and restores the room cleanly.
    await act(async () => pendingLeaves[0]?.(false));
    expect(h.state.makesWay).toBe(false);
    expect(h.state.view).toBe("files");
  });

  it("does not dead-zone Alt+ArrowLeft/Right when the pointer hovers over the room while focus is on a map control", async () => {
    const h = renderGroundHarness();
    await screen.findByRole("list", { name: "All drives entries" });
    h.openView("files");
    await screen.findByRole("region", { name: "Files" });
    h.openView("inbox");
    await screen.findByRole("region", { name: "Chats" });
    h.openView("sync");
    await screen.findByRole("region", { name: "Sync" });

    // Focus a map control FIRST, then move the pointer inside the room (setting pointing = true).
    const flagBtn = within(flags()).getAllByRole("button")[0];
    flagBtn.focus();
    fireEvent.pointerMove(screen.getByRole("button", { name: "Inside Sync" }));

    // Alt+ArrowLeft must still step strictly ONCE (Sync -> Chats, not dead-zoned and not double-stepped!).
    fireEvent.keyDown(flagBtn, { key: "ArrowLeft", altKey: true });
    expect(await screen.findByRole("region", { name: "Chats" })).toBeInTheDocument();
    expect(h.state.view).toBe("inbox");

    // Same for Alt+ArrowRight (Chats -> Sync).
    flagBtn.focus();
    fireEvent.pointerMove(screen.getByRole("button", { name: "Inside Chats" }));
    fireEvent.keyDown(flagBtn, { key: "ArrowRight", altKey: true });
    expect(await screen.findByRole("region", { name: "Sync" })).toBeInTheDocument();
    expect(h.state.view).toBe("sync");
  });

  it("hides multi-stone rocks during OpenFile canLeave makeRoomWay without churning room.faces, and restores them on veto", async () => {
    let resolveLeave: ((allow: boolean) => void) | null = null;
    const canLeave = vi.fn(
      () =>
        new Promise<boolean>((done) => {
          resolveLeave = done;
        }),
    );
    function DraftViewer({ frame }: LeafViewerProps) {
      useEffect(() => {
        frame?.say({ canLeave });
      }, [frame]);
      return <div data-testid="draft-file">Unsaved file</div>;
    }

    const h = renderGroundHarness({ shellMore: { LeafViewer: DraftViewer } });
    await screen.findByRole("list", { name: "All drives entries" });
    for (const folder of ["Notes", "Journal", "2026"]) await enterFolder(folder);
    const fileRow = document.querySelector<HTMLElement>(
      `.journey-face [data-row="${RIVER_IDS.harborWalk}"]`,
    ) as HTMLElement;
    fireEvent.doubleClick(fileRow);
    await screen.findByTestId("draft-file");

    h.openView("notes");
    await screen.findByRole("region", { name: "Notes" });
    expect(roomed()).toHaveAttribute("data-roomed-multi");
    expect(document.querySelectorAll(".room-multi-stones [data-room-stone]")).toHaveLength(3);
    const facesBefore = h.state.roomApi?.faces;
    expect(Object.keys(facesBefore ?? {})).toEqual(["rail", "list", "editor"]);

    // Jump via Places behind to 2026 (no file): OpenFile's canLeave triggers makeRoomWay(true).
    fireEvent.click(await screen.findByRole("button", { name: "Places behind" }));
    const items = await screen.findAllByRole("menuitem");
    fireEvent.click(
      items.find(
        (el) => el.textContent?.startsWith("2026") && el.textContent.includes(", Folder"),
      ) as HTMLElement,
    );
    await waitFor(() => expect(canLeave).toHaveBeenCalledTimes(1));

    // Multi-stone rocks hide so the underlying river rock backs the file prompt solidly,
    // while room.faces stays intact (no layout churn on the hidden Notes room).
    expect(h.state.makesWay).toBe(true);
    expect(roomed()).not.toHaveAttribute("data-roomed-multi");
    expect(document.querySelector(".room-multi-stones")).toBeNull();
    expect(h.state.roomApi?.faces).toBe(facesBefore);

    // Refusing ("Keep editing") restores multi-stone rocks and Notes cleanly.
    await act(async () => resolveLeave?.(false));
    expect(h.state.makesWay).toBe(false);
    expect(roomed()).toHaveAttribute("data-roomed-multi");
    expect(document.querySelectorAll(".room-multi-stones [data-room-stone]")).toHaveLength(3);
    expect(h.state.roomApi?.faces).toBe(facesBefore);
  });

  it("gates requested Settings stone and folder proposed-texts navigation until active room unmounts (B1)", async () => {
    resetRequestedPlaceForTest();
    resetProposedTextsStoneForTest();
    settingsStoneStore.getState().reset();
    settingsUiStore.getState().clearReveal();
    capabilitiesStore.getState().applySnapshot({
      ...DEFAULT_CAPABILITIES,
      trayIcon: true,
      notes: true,
    });

    const FakeTextsPanel: NonNullable<
      Awaited<ReturnType<NonNullable<JourneyShell["folderTexts"]>>>
    > = ({ at, onClose }) => (
      <div data-testid="room-to-folder-texts">
        <span>{`Inline texts for ${at.folder}`}</span>
        <button type="button" onClick={onClose}>
          Back to folder
        </button>
      </div>
    );

    const firstDrive = RIVER_DRIVES[0];
    const settingsPlace: PlaceVm = {
      id: "settings",
      title: "Settings",
      icon: "gear",
      cloth: "green",
      // Include a folder link to prove `{ own: true }` still lands on the own Settings stone.
      folders: [`keeper://d/${firstDrive.domain}/node/${RIVER_IDS.notes}`],
      reading: { tone: "quiet", text: "This device", icon: "gear" },
      face: {
        acts: [],
        rows: [],
        empty: "Settings stone body",
        links: [],
      },
      ties: [],
    };
    const basePlaces = placesFixture(0).filter((p) => p.id !== "settings");
    const h = renderGroundHarness({
      bindViewDoor: true,
      places: [...basePlaces, settingsPlace],
      shellMore: {
        folderTexts: async () => FakeTextsPanel,
      },
    });
    await screen.findByRole("list", { name: "All drives entries" });

    try {
      // 1. Open Notes room with a beforeLeave guard that first refuses, then allows.
      primaryViewStore.setState({ view: "notes" });
      h.openView("notes");
      await screen.findByRole("region", { name: "Notes" });

      let allowLeave = false;
      const beforeLeave = vi.fn(async () => allowLeave);
      act(() => void h.state.roomApi?.beforeLeave(beforeLeave));

      // Refused leave: stays in Notes with zero stale Settings stone state.
      await act(async () => {
        openSetting("notes-search");
      });
      expect(beforeLeave).toHaveBeenCalledTimes(1);
      expect(h.state.view).toBe("notes");
      expect(settingsStoneStore.getState().category).toBeNull();
      expect(settingsStoneStore.getState().focusSection).toBeNull();

      // Allowed leave: synchronously runs commit() while `room !== null`, then `room` becomes `null`;
      // RiverView waits until `room === null`, opens the own Settings stone, and drills into Notes!
      allowLeave = true;
      await act(async () => {
        openSetting("notes-search");
      });
      expect(beforeLeave).toHaveBeenCalledTimes(2);
      await waitFor(() => expect(screen.queryByRole("region", { name: "Notes" })).toBeNull());
      await waitFor(() =>
        expect(settingsStoneStore.getState()).toMatchObject({
          category: "notes",
          focusSection: "notes-search",
        }),
      );
      expect(screen.getByRole("heading", { name: "Settings" })).toBeInTheDocument();

      // 2. Open Notes room again and trigger openProposedTexts targeting the Notes folder on the River.
      primaryViewStore.setState({ view: "notes" });
      h.openView("notes");
      await screen.findByRole("region", { name: "Notes" });

      await act(async () => {
        openProposedTexts({
          server: firstDrive.server,
          domain: firstDrive.domain,
          folder: RIVER_IDS.notes,
          link: `keeper://d/${firstDrive.domain}/node/${RIVER_IDS.notes}`,
          title: "Notes",
        });
      });
      await waitFor(() => expect(screen.queryByRole("region", { name: "Notes" })).toBeNull());
      expect(await screen.findByTestId("room-to-folder-texts")).toHaveTextContent(
        `Inline texts for ${RIVER_IDS.notes}`,
      );
      expect(proposedTextsStoneStore.getState().openFolder).toMatchObject({
        server: firstDrive.server,
        domain: firstDrive.domain,
        folder: RIVER_IDS.notes,
      });
      expect(settingsUiStore.getState().reveal).toBeNull();
    } finally {
      resetRequestedPlaceForTest();
      resetProposedTextsStoneForTest();
      settingsStoneStore.getState().reset();
      settingsUiStore.getState().clearReveal();
    }
  });
});

describe("an agent's file over a room (E03-REQ-01)", () => {
  it("leads back to the room and the river of before, once the file lets the person go", async () => {
    resetRequestedPlaceForTest();
    resetAgentShowForTest();
    let may = false;
    const LeafViewer: JourneyShell["LeafViewer"] = ({ node, frame }) => {
      useEffect(() => {
        frame?.viewer.say({ canLeave: async () => may });
      }, [frame]);
      return <p>{`The file ${node.id}`}</p>;
    };
    vi.mocked(filesReadonlyListAll).mockResolvedValue({
      path: "notes",
      entries: [{ id: "e-1", path: "notes/a.md", node: { id: "f-notes-0", lifecycle: "active" } }],
    } as never);
    const h = renderGroundHarness({ bindViewDoor: true, shellMore: { LeafViewer } });
    await screen.findByRole("list", { name: "All drives entries" });
    // As the shell does it: a view that is set is the room over the river.
    const off = primaryViewStore.subscribe(({ view }, was) => {
      if (view !== was.view && view !== RIVER_VIEW) h.openView(view as RoomView);
    });
    const file = () => screen.queryByText("The file f-notes-0");
    try {
      act(() => primaryViewStore.setState({ view: "notes" }));
      await screen.findByRole("region", { name: "Notes" });
      act(() => {
        agentShowStore.getState().receive({
          seq: 1,
          server: RIVER_DRIVES[0].server,
          domain: RIVER_DRIVES[0].domain,
          by: "mcp",
          bringForward: true,
          kind: "path",
          path: "notes/a.md",
          drive: "main",
          folder: "notes",
          entryId: "e-1",
        });
      });
      await waitFor(() => expect(file()).not.toBeNull());
      expect(screen.queryByRole("region", { name: "Notes" })).toBeNull();
      await waitFor(() => expect(agentShowStore.getState().active).toMatchObject({ seq: 1 }));

      // It holds something: it is asked where it can be seen, and nothing has moved.
      await act(async () => agentShowStore.getState().goBack());
      expect(file()).not.toBeNull();
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(agentShowStore.getState().active).toMatchObject({ seq: 1 });

      may = true;
      await act(async () => agentShowStore.getState().goBack());
      await screen.findByRole("region", { name: "Notes" });
      expect(file()).toBeNull();
      expect(agentShowStore.getState()).toMatchObject({ active: null, returnTo: null });
      await waitFor(() => expect(river()).toHaveTextContent("All drives"));
    } finally {
      off();
      resetAgentShowForTest();
      resetRequestedPlaceForTest();
    }
  });
});
