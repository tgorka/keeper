/**
 * A click is for what the hand saw (all-in-river, Story 4.5), on the real map: no second click of two, and none made before a stone or a
 * row was seen, leads anywhere.
 */
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { lateClick } from "@/test/late-click";
import { crumbs, opened, rig, river, settle } from "@/test/river-map-rig";
import { growRiver, resetRiverFixture, shapeRiver } from "../../../dev/river-fixture";
import { SEEN_MS } from "./came";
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
