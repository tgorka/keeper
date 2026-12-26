/** The real map while a view of keeper's stands over it (D-123): what it tells the room, whose the keys are, and what asks first. */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { agentShown, type WindowShowEvent } from "@/lib/links/agent-show-river";
import type { RoomDoor, RoomOnRiver } from "@/lib/room/ground";
import { platformStore } from "@/lib/stores/platform";
import { back, flags, goTo, rig, river, settle, shellWith } from "@/test/river-map-rig";
import { RIVER_DRIVES, RIVER_IDS } from "../../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { FEATURE_STONE } from "../pressed";
import RiverView, { resetFollowedLinksForTest } from "../river-view";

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

  it("lets Back and Escape lead off the view, and walks nothing under it", async () => {
    const { door } = await under();
    const path = () => screen.getByRole("navigation", { name: "Breadcrumb" }).textContent;
    const before = path();
    expect(before).toMatch(/Sync$/);
    fireEvent.keyDown(document.body, { key: "[" });
    expect(door.back).toHaveBeenCalledOnce();
    const flag = within(flags()).getAllByRole("button")[0];
    fireEvent.keyDown(flag, { key: "Escape" });
    expect(door.back).toHaveBeenCalledTimes(2);
    for (const key of ["ArrowLeft", "ArrowRight", "ArrowDown"]) fireEvent.keyDown(flag, { key });
    await settle();
    expect(path()).toBe(before);
    // Nothing is behind on the map, and the arrow leads off the view all the same.
    expect(back()).toHaveAccessibleName("Back to river");
    fireEvent.click(back());
    expect(door.back).toHaveBeenCalledTimes(3);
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
