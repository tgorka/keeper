/**
 * A click is for what the hand saw (all-in-river, Story 4.5), on the real map: no second click of two, and none made before a stone or a
 * row was seen, leads anywhere.
 */
import { act, createEvent, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { coreClient, resetCoreClientForTest } from "@/lib/core";
import { lateClick } from "@/test/late-click";
import { crumbs, goTo, opened, rig, river, settle } from "@/test/river-map-rig";
import {
  growRiver,
  RIVER_DOMAIN,
  RIVER_IDS,
  resetRiverFixture,
  riverViewNode,
  shapeRiver,
} from "../../../dev/river-fixture";
import { placesFixture } from "../../../dev/river-places-fixture";
import { Atlas } from "./atlas";
import { came, isUnseen, SEEN_MS } from "./came";
import { Connections } from "./connections";
import type { DrawnFaceProps, PlaceBodyProps, PlaceVm } from "./places/contract";
import { PlaceStone } from "./places/place-stone";
import { FEATURE_STONE } from "./pressed";
import { writingLayout } from "./writing-layout";
import { WritingPreview } from "./writing-preview";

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

it("never blocks a zero-timestamp or mismatched-clock synthetic click, while tolerating small clock skew", async () => {
  const el = document.createElement("div");
  came(el);
  expect(isUnseen(el, 0)).toBe(false);
  expect(isUnseen(el, -10)).toBe(false);
  expect(isUnseen(el, performance.now() + 20)).toBe(true);
  expect(isUnseen(el, performance.now() + 100)).toBe(false);
  expect(isUnseen(el, performance.now() - 20_000)).toBe(false);

  await begin();
  const wiki = row("wiki");
  const synthetic = createEvent.click(wiki, { detail: 1 });
  Object.defineProperty(synthetic, "timeStamp", { value: 0 });
  fireEvent(wiki, synthetic);
  await isAt("All drives", "wiki");
});

it("marks PlaceStone unseen when drilling into a crumb, resolving StoneBody, or resolving DrawnStone", async () => {
  const bounds = { left: 100, top: 100, width: 520, height: 520 };
  const basePlace = (face: Partial<PlaceVm["face"]>): PlaceVm => ({
    id: "sync",
    title: "Sync",
    icon: "sync",
    cloth: "green",
    folders: [],
    ties: [],
    reading: { text: "Quiet", tone: "quiet" },
    face: {
      lead: "",
      acts: [],
      rows: [],
      empty: "",
      links: [],
      ...face,
    },
  });
  let resolveBody!: (C: (props: PlaceBodyProps) => ReactNode) => void;
  const loadBody = () =>
    new Promise<(props: PlaceBodyProps) => ReactNode>((resolve) => {
      resolveBody = resolve;
    });
  const props = {
    bounds,
    cutout: "rock-lichen",
    onlyFresh: false,
    onOnlyFresh: () => {},
    pin: null,
    returnedTo: null,
    onRow: () => {},
    onTarget: () => {},
    driveOf: () => undefined,
  };
  const { rerender, unmount } = render(
    <ul>
      <PlaceStone {...props} place={basePlace({ rows: [{ id: "d1", title: "drive" }] })} />
    </ul>,
  );
  await settle(SEEN_MS + 60);
  expect(isUnseen(screen.getByText("Sync"), performance.now())).toBe(false);

  // Drill into a crumb with a lazy StoneBody.
  rerender(
    <ul>
      <PlaceStone
        {...props}
        place={basePlace({ crumb: "Drive", bodyKey: "d1", body: loadBody, cancel: () => {} })}
      />
    </ul>,
  );
  expect(isUnseen(screen.getByRole("button", { name: "Cancel" }), performance.now())).toBe(true);

  // Wait past SEEN_MS before the lazy StoneBody resolves.
  await settle(SEEN_MS + 60);
  expect(isUnseen(screen.getByRole("button", { name: "Cancel" }), performance.now())).toBe(false);
  await act(async () => {
    resolveBody(() => <button type="button">Pause drive</button>);
  });
  const pause = await screen.findByRole("button", { name: "Pause drive" });
  expect(isUnseen(pause, performance.now())).toBe(true);
  unmount();

  // DrawnStone resolving after SEEN_MS marks its stone unseen too.
  let resolveDrawn!: (C: (props: DrawnFaceProps) => ReactNode) => void;
  const draw = () =>
    new Promise<(props: DrawnFaceProps) => ReactNode>((resolve) => {
      resolveDrawn = resolve;
    });
  render(
    <ul>
      <PlaceStone {...props} place={basePlace({ draw })} />
    </ul>,
  );
  await settle(SEEN_MS + 60);
  await act(async () => {
    resolveDrawn(() => <button type="button">Drawn act</button>);
  });
  expect(
    isUnseen(await screen.findByRole("button", { name: "Drawn act" }), performance.now()),
  ).toBe(true);
});

it("marks WritingPreview and Connections stones unseen on mount and when links resolve", async () => {
  rig({ linkedFiles: true });
  const { node } = riverViewNode({ target: RIVER_DOMAIN, node: RIVER_IDS.harborWalk });
  const bounds = { left: 700, top: 120, width: 320, height: 220 };
  const { unmount } = render(
    <ul>
      <WritingPreview
        node={node}
        bounds={bounds}
        canOpen
        onOpen={() => {}}
        onInspect={() => {}}
        onMenu={() => {}}
      />
    </ul>,
  );
  const openBtn = screen.getByRole("button", { name: /Open/i });
  expect(isUnseen(openBtn, performance.now())).toBe(true);
  await settle(SEEN_MS + 60);
  expect(isUnseen(openBtn, performance.now())).toBe(false);
  unmount();

  const atlas = new Atlas(coreClient(), [RIVER_DOMAIN]);
  atlas.idOf(RIVER_DOMAIN, node.id);
  const layout = writingLayout({ width: 1260, height: 910 }, "falls", 0, []);
  if (layout === null) throw new Error("missing layout");
  render(
    <Connections
      atlas={atlas}
      file={node}
      revision="1"
      cutout="rock-lichen"
      layout={layout}
      talking={false}
      position={{ offset: 0 }}
      onPosition={() => {}}
      onBack={() => {}}
      onVisit={() => {}}
      onMenu={() => {}}
    >
      {({ face, side }) => (
        <ul>
          {face}
          {side}
        </ul>
      )}
    </Connections>,
  );
  expect(isUnseen(screen.getByRole("button", { name: "Files" }), performance.now())).toBe(true);
  await waitFor(() =>
    expect(document.querySelector(".connections-stone button")).toBeInTheDocument(),
  );
  expect(
    isUnseen(document.querySelector(".connections-stone button") as HTMLElement, performance.now()),
  ).toBe(true);
});
