/**
 * A click is for what the hand saw (all-in-river, Story 4.5), on the real map: no second click of two, and none made before a stone or a
 * row was seen, leads anywhere.
 */
import { act, createEvent, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { lateClick } from "@/test/late-click";
import { crumbs, goTo, opened, rig, river, settle } from "@/test/river-map-rig";
import { growRiver, resetRiverFixture, shapeRiver } from "../../../dev/river-fixture";
import { placesFixture } from "../../../dev/river-places-fixture";
import { came, isUnseen, SEEN_MS } from "./came";
import { FEATURE_STONE } from "./pressed";

beforeAll(() => FEATURE_STONE.load());
afterEach(() => {
  resetCoreClientForTest();
  resetRiverFixture();
  vi.restoreAllMocks();
});

const row = (name: string) =>
  [...river().querySelectorAll<HTMLElement>("[data-row]")].find((one) =>
    one.textContent?.startsWith(name),
  ) as HTMLElement;
const isAt = (...path: string[]) => waitFor(() => expect(crumbs()).toEqual(path));
const ready = async (name: string) => {
  await waitFor(() => expect(row(name)).toBeDefined());
  return row(name);
};
/** The map of modules, with its rows long in sight. */
const begin = async () => {
  const transport = rig();
  shapeRiver();
  await opened();
  await ready("wiki");
  await settle(SEEN_MS + 60);
  return transport;
};

it("does not walk two folders deep by a double click on one", async () => {
  await begin();
  fireEvent.click(row("wiki"), { detail: 1 });
  await isAt("All drives", "wiki");
  await ready("journal");
  // However late the second is heard, and however long the new row stood there by then.
  await settle(SEEN_MS + 60);
  fireEvent.click(row("journal"), { detail: 2 });
  fireEvent.doubleClick(row("journal"), { detail: 2 });
  await settle(200);
  expect(crumbs()).toEqual(["All drives", "wiki"]);
  // Nor does it open a file that came under it.
  const opens = vi.fn();
  row("Harbor notes").addEventListener("dblclick", opens);
  fireEvent.click(row("Harbor notes"), { detail: 2 });
  fireEvent.doubleClick(row("Harbor notes"), { detail: 2 });
  expect(opens).not.toHaveBeenCalled();
  // A press of its own leads there as ever, by a pointer and by a key.
  fireEvent.click(row("journal"), { detail: 1 });
  await isAt("All drives", "wiki", "journal");
});

it("hears no click that was made before the stone could be seen, and the next one at once", async () => {
  await begin();
  fireEvent.click(row("wiki"), { detail: 1 });
  await isAt("All drives", "wiki");
  await ready("journal");
  await settle(500);
  // Made on what stood there before, half a second ago, and heard only now.
  lateClick(row("journal"), 900, 1);
  // Nor the second of the two, which was on its way as well.
  lateClick(row("journal"), 750, 2);
  await settle(200);
  expect(crumbs()).toEqual(["All drives", "wiki"]);
  // Pressed again at once it is the second by the browser's count, and a press all the same.
  lateClick(row("journal"), 0, 2);
  await isAt("All drives", "wiki", "journal");
});

it("lets a key press what has the focus, whenever that came", async () => {
  await begin();
  fireEvent.click(row("wiki"), { detail: 0 });
  await isAt("All drives", "wiki");
  fireEvent.click(await ready("journal"), { detail: 0 });
  await isAt("All drives", "wiki", "journal");
});

it("hears no click on a row that has just come up from below, and leaves one that stayed alone", async () => {
  const transport = await begin();
  // What stands first goes, and each row after it comes up under the pointer.
  growRiver.remove("m-inbox");
  act(() => transport.emit([], true));
  await waitFor(() => expect(row("inbox")).toBeUndefined());
  lateClick(row("wiki"), 0, 1);
  await settle(100);
  expect(crumbs()).toEqual(["All drives"]);
  await settle(SEEN_MS + 60);
  // One that comes below them all moves none.
  growRiver.folder("m-last", "zz last of all", "n-root");
  act(() => transport.emit([], true));
  await settle(60);
  lateClick(row("wiki"), 0, 1);
  await isAt("All drives", "wiki");
});

it("opens a file by its double click though the first one chose it", async () => {
  await begin();
  fireEvent.click(row("wiki"), { detail: 0 });
  await isAt("All drives", "wiki");
  const file = await ready("Harbor notes");
  await settle(SEEN_MS + 60);
  const heard = vi.fn();
  file.addEventListener("dblclick", heard);
  fireEvent.click(file, { detail: 1 });
  fireEvent.click(file, { detail: 2 });
  fireEvent.doubleClick(file, { detail: 2 });
  expect(heard).toHaveBeenCalledOnce();
  expect(screen.queryAllByRole("alert")).toEqual([]);
});

it("hears no click on a right-bank stone the wheel just brought, and opens it once seen", async () => {
  await begin();
  const firstBank = () => document.querySelector<HTMLElement>('[data-place="right"][data-stone]');
  const titleOf = (el: HTMLElement | null) => el?.dataset.stoneTitle;
  const before = titleOf(firstBank());
  expect(before).toBeTruthy();

  fireEvent.wheel(firstBank() as HTMLElement, { deltaY: 120 });
  await waitFor(() => expect(titleOf(firstBank())).not.toBe(before));
  const after = titleOf(firstBank()) as string;
  const btn = () => firstBank()?.querySelector<HTMLElement>("[data-stone-button]") as HTMLElement;

  // Made right after the wheel, before the stone that came under the pointer could be seen.
  lateClick(btn(), 0, 1);
  await settle(100);
  expect(crumbs()).toEqual(["All drives"]);

  // Made before the wheel on a busy page and heard only after the stone has stood in sight.
  await settle(SEEN_MS + 60);
  lateClick(btn(), SEEN_MS + 250, 1);
  await settle(100);
  expect(crumbs()).toEqual(["All drives"]);

  // A deliberate click made once the new stone has stood in sight (> SEEN_MS) opens it.
  lateClick(btn(), 0, 1);
  await isAt("All drives", after);
});

it("hears no late click on a feature stone made before it stood", async () => {
  rig();
  shapeRiver();
  const run = vi.fn(async () => null);
  const places = placesFixture(0).map((one) =>
    one.id !== "notifications"
      ? one
      : {
          ...one,
          folders: [],
          face: { ...one.face, acts: [{ id: "see-all", label: "Mark all seen", run }] },
        },
  );
  await opened({ places });
  await settle(SEEN_MS + 60);
  goTo("Notifications");
  const actBtn = await screen.findByRole("button", { name: "Mark all seen" });
  lateClick(actBtn, 0, 1);
  await settle(60);
  expect(run).not.toHaveBeenCalled();

  await settle(SEEN_MS + 60);
  lateClick(actBtn, 0, 1);
  await waitFor(() => expect(run).toHaveBeenCalledOnce());
});

it("never blocks a zero-timestamp or mismatched-clock synthetic click", async () => {
  const el = document.createElement("div");
  came(el);
  expect(isUnseen(el, 0)).toBe(false);
  expect(isUnseen(el, -10)).toBe(false);
  expect(isUnseen(el, performance.now() + 100)).toBe(false);
  expect(isUnseen(el, performance.now() - 20_000)).toBe(false);

  await begin();
  const wiki = row("wiki");
  const synthetic = createEvent.click(wiki, { detail: 1 });
  Object.defineProperty(synthetic, "timeStamp", { value: 0 });
  fireEvent(wiki, synthetic);
  await isAt("All drives", "wiki");
});
