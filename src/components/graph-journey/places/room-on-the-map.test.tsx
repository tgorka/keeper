/** The real map while a view of keeper's stands over it (D-123): what it tells the room, whose the keys are, and what asks first. */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import RoomOverRiver, { type RoomHandle } from "@/components/room/room";
import { resetCoreClientForTest } from "@/lib/core";
import { agentShown, type WindowShowEvent } from "@/lib/links/agent-show-river";
import type { RoomDoor, RoomGround, RoomOnRiver, RoomWalkHandlers } from "@/lib/room/ground";
import { type Rect, type Room, useRoom } from "@/lib/room/room";
import type { RoomView } from "@/lib/room/rooms";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { platformStore } from "@/lib/stores/platform";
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
import { FEATURE_STONE } from "../pressed";
import RiverView, { resetFollowedLinksForTest } from "../river-view";
import type { JourneyShell } from "../shell-port";

beforeAll(() => FEATURE_STONE.load());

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
});

describe("what leads somewhere asks the room first", () => {
  it("goes to a flag's place once the view may be left, and not before", async () => {
    const { door } = await under();
    goTo("Messages");
    await waitFor(() => expect(door.leave).toHaveBeenCalled());
    await settle();
    expect(document.querySelector("[data-place-stone]")).toBeNull();
    act(() => door.leave.mock.lastCall?.[0]());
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
    expect(held.back).toHaveBeenCalledOnce();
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
    act(() => door.leave.mock.lastCall?.[0]());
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

  it("leads down from the bar to the answer under the view", async () => {
    const { door, tell } = await under({}, ask);
    fireEvent.click(bar());
    fireEvent.keyDown(bar(), { key: "ArrowDown" });
    expect(door.leave).toHaveBeenCalledOnce();
    tell(null);
    act(() => door.leave.mock.lastCall?.[0]());
    expect(document.activeElement?.closest("[data-search-answer]")).not.toBeNull();
  });

  it("leaves the view before the stone's own filter opens", async () => {
    const { door, tell } = await under();
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Filter in All drives" }));
    expect(door.leave).toHaveBeenCalledOnce();
    expect(document.querySelector("[data-filter-field]")).toBeNull();
    tell(null);
    act(() => door.leave.mock.lastCall?.[0]());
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
    door.owns.mockReturnValue(true);
    for (const key of keys) fireEvent.keyDown(document.body, { key });
    door.owns.mockReturnValue(false);
    tell({ ...room, covered: true });
    for (const key of keys) fireEvent.keyDown(document.body, { key });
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
function renderGroundHarness(options: { shellMore?: Partial<JourneyShell> } = {}) {
  rig();
  const port = placesPort(placesFixture(0), docFixture(0));
  const shell: JourneyShell = { ...shellWith(port), ...options.shellMore };
  const available = new Set<string>(Object.keys(ROOM_TITLES));
  const state: {
    view: RoomView | null;
    setView: (next: RoomView | null) => void;
    roomApi: Room | null;
  } = {
    view: null,
    setView: () => {},
    roomApi: null,
  };

  function RoomBody({ id }: { id: RoomView }) {
    const api = useRoom();
    state.roomApi = api;
    return (
      <div data-testid={`pane-${id}`}>
        <button type="button">Inside {ROOM_TITLES[id]}</button>
      </div>
    );
  }

  function Harness() {
    const [active, setActive] = useState<RoomView | null>(null);
    const [face, setFace] = useState<Rect | null | undefined>(undefined);
    const [covered, setCovered] = useState(false);
    const roomHandle = useRef<RoomHandle>(null);
    const walkHandlers = useRef<RoomWalkHandlers | null>(null);
    const activeRef = useRef(active);
    activeRef.current = active;
    state.view = active;

    const passGuard = useCallback((commit: () => void, stays?: () => void) => {
      const asked = roomHandle.current?.ask("leave") ?? null;
      if (asked === null) {
        commit();
        return;
      }
      void asked.then((may) => {
        if (may) commit();
        else stays?.();
      });
    }, []);

    state.setView = (next) => {
      if (activeRef.current === next) return;
      if (activeRef.current === null) {
        setActive(next);
        return;
      }
      passGuard(() => setActive(next));
    };

    const door = useMemo<RoomDoor>(
      () => ({
        leave: (go, stays) =>
          passGuard(() => {
            setActive(null);
            queueMicrotask(go);
          }, stays),
        open: (target, stays) => passGuard(() => setActive(target as RoomView), stays),
        within: () => roomHandle.current?.within() ?? false,
        back: () => {
          if (roomHandle.current === null) setActive(null);
          else roomHandle.current.back();
        },
        focus: () => roomHandle.current?.focus(),
        owns: (event) => roomHandle.current?.owns(event) ?? false,
        place: (next) => setFace((was) => (sameRect(was, next) ? was : next)),
        makeWay: () => {},
      }),
      [passGuard],
    );

    const rooms = useMemo<RoomGround>(
      () => ({
        isHere: (v) => available.has(v),
        mayLeave: (commit, stays) => {
          if (activeRef.current === null) commit();
          else passGuard(commit, stays);
        },
        show: (target) => setActive(target === "journey" ? null : (target as RoomView)),
        placeOf: () => undefined,
        connect: (handlers) => {
          walkHandlers.current = handlers;
        },
      }),
      [passGuard],
    );

    const onRiver = useMemo<RoomOnRiver | null>(
      () =>
        active === null
          ? null
          : {
              view: active,
              title: ROOM_TITLES[active],
              width: 640,
              covered,
              door,
            },
      [active, covered, door],
    );

    return (
      <div className="relative flex">
        <div className={covered ? "invisible" : ""} inert={covered}>
          <RiverView shell={shell} room={onRiver} rooms={rooms} />
        </div>
        {active !== null && (
          <RoomOverRiver
            key={active}
            view={active}
            title={ROOM_TITLES[active]}
            face={face}
            makesWay={false}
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
    available,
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
});
