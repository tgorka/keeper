/**
 * The ways back come by themselves once the map stands (`ways-back.tsx`), over the real River: nobody
 * waits for them, and where they do not come Back and Forward work as they are.
 */
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import type { RoomDoor, RoomGround, RoomOnRiver } from "@/lib/room/ground";
import { back, enter, gate, opened, rig, settle, shellWith } from "@/test/river-map-rig";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { WAYS_BACK } from "../pressed";
import RiverView from "../river-view";
import type { HistoryChange } from "./contract";

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const narrow = () => screen.queryByRole("button", { name: "Places behind" });

it("leaves the map whole when they do not come, and says nothing", async () => {
  const load = vi.spyOn(WAYS_BACK, "load").mockRejectedValue(new Error("no such file"));
  rig();
  await opened();
  await waitFor(() => expect(load).toHaveBeenCalled());
  await settle();
  expect(narrow()).toBeNull();
  expect(screen.queryByRole("alert")).toBeNull();
  await enter("Notes");
  fireEvent.click(back());
  await screen.findByRole("list", { name: "All drives entries" });
});

it("are asked for once the map stands, and write where the person went meanwhile", async () => {
  const load = vi.spyOn(WAYS_BACK, "load");
  const slow = gate((operation) => operation === "graph.river");
  slow.rig();
  slow.shut();
  const sent: HistoryChange[] = [];
  const doc = { off: false, visits: [] };
  const history = {
    doc: { get: () => doc, subscribe: () => () => {} },
    change: async (change: HistoryChange) => void sent.push(change),
  };
  const map = opened({ port: { ...placesPort(), history } });
  await settle();
  expect(load).not.toHaveBeenCalled();
  await slow.open();
  await map;
  await enter("Notes");
  await waitFor(() => expect(narrow()).toBeInTheDocument());
  await waitFor(() => expect(sent).toHaveLength(1));
  expect(sent[0]).toMatchObject({ kind: "visit", visit: { title: "Notes" } });
});

it("records zero room titles to kept on-disk history and lists rooms in Places behind", async () => {
  rig();
  const sent: HistoryChange[] = [];
  const doc = { off: false, visits: [] };
  const history = {
    doc: { get: () => doc, subscribe: () => () => {} },
    change: async (change: HistoryChange) => void sent.push(change),
  };
  const port = { ...placesPort(placesFixture(0), docFixture(0)), history };
  const shell = shellWith(port);
  const door: RoomDoor = {
    leave: (go) => go?.(),
    open: () => {},
    within: () => false,
    back: () => {},
    focus: () => {},
    owns: () => false,
    place: () => {},
    makeWay: () => {},
  };
  let activeView: string | null = null;
  const shown: string[] = [];
  const rooms: RoomGround = {
    isHere: () => true,
    mayLeave: (commit) => commit(),
    show: (v) => {
      activeView = v === "journey" ? null : v;
      shown.push(v);
    },
    placeOf: () => undefined,
    connect: () => {},
  };
  const makeRoom = (v: string, title: string): RoomOnRiver => ({
    view: v,
    title,
    width: 640,
    covered: false,
    door,
  });
  const renderAt = (r: RoomOnRiver | null) => <RiverView shell={shell} room={r} rooms={rooms} />;
  const view = render(renderAt(null));
  await screen.findByRole("list", { name: "All drives entries" });
  await enter("Notes");
  await waitFor(() => expect(sent).toHaveLength(1));

  // Open Files then Chats over the map.
  view.rerender(renderAt(makeRoom("files", "Files")));
  view.rerender(renderAt(makeRoom("inbox", "Chats")));
  await settle();

  // Kept on-disk history NEVER receives Files or Chats.
  expect(sent).toHaveLength(1);
  expect(JSON.stringify(sent)).not.toMatch(/Files|Chats/);

  // Places behind sees Chats as `here` and lists Files (View, no drive marks), Notes (Folder), All drives (Drives).
  fireEvent.click(screen.getByRole("button", { name: "Places behind" }));
  const items = await screen.findAllByRole("menuitem");
  expect(items.map((el) => el.textContent)).toEqual([
    "Files, View",
    expect.stringMatching(/^Notes, Folder/),
    "All drives, Drives",
    "Whole history",
  ]);
  fireEvent.click(items[0]);
  expect(shown).toEqual(["files"]);
  expect(activeView).toBe("files");
});
