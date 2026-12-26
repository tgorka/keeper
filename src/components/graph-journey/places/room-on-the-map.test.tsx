/** The real map while a view of keeper's stands over it (D-123): what it tells the room, whose the keys are, and what asks first. */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import type { RoomDoor, RoomOnRiver } from "@/lib/room/ground";
import { platformStore } from "@/lib/stores/platform";
import { back, flags, goTo, rig, river, settle, shellWith } from "@/test/river-map-rig";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { FEATURE_STONE } from "../pressed";
import RiverView from "../river-view";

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

async function under(more: Partial<RoomOnRiver> = {}) {
  rig();
  const showing = vi.fn<(ids: readonly string[]) => void>();
  const port = { ...placesPort(placesFixture(0), docFixture(0)), showing };
  const held = door();
  const shell = shellWith(port);
  const element = (room: RoomOnRiver | null) => <RiverView shell={shell} room={room} />;
  const view = render(element(null));
  await screen.findByRole("list", { name: "All drives entries" });
  const room: RoomOnRiver = { view: "sync", width: 640, covered: false, door: held, ...more };
  view.rerender(element(room));
  return {
    door: held,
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
    fireEvent.keyDown(document.body, { key: "[" });
    expect(door.back).toHaveBeenCalledOnce();
    const flag = within(flags()).getAllByRole("button")[0];
    fireEvent.keyDown(flag, { key: "Escape" });
    expect(door.back).toHaveBeenCalledTimes(2);
    for (const key of ["ArrowLeft", "ArrowRight", "ArrowDown"]) fireEvent.keyDown(flag, { key });
    await settle();
    expect(path()).toBe(before);
    expect(back()).toBeDisabled();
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

it("keeps the map's own conversation folded while a view stands there", async () => {
  rig();
  const panel = vi.fn(async () => () => <p>The conversation</p>);
  const port = placesPort(placesFixture(0), docFixture(0));
  const shell = { ...shellWith(port), talk: { panel, dictates: () => false } };
  const room = { view: "sync", width: 640, covered: false, door: door() };
  const view = render(<RiverView shell={shell} room={room} />);
  await waitFor(() => expect(document.querySelector("[data-talk-ask]")).not.toBeNull());
  const chord = () => fireEvent.keyDown(document.body, { key: "\\", altKey: true });
  chord();
  await settle();
  expect(panel).not.toHaveBeenCalled();
  view.rerender(<RiverView shell={shell} room={null} />);
  chord();
  await waitFor(() => expect(panel).toHaveBeenCalled());
});

it("rests every feature's feed under full screen, and none on the stone", async () => {
  const { showing, tell, room } = await under();
  expect(showing.mock.lastCall?.[0]).toContain("messages");
  tell({ ...room, covered: true });
  expect(showing).toHaveBeenLastCalledWith([]);
  tell(room);
  expect(showing.mock.lastCall?.[0]).toContain("messages");
});
