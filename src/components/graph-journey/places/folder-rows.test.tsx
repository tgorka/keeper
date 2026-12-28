/**
 * A feature's rows on the stone of its own folder, where that holds nothing (all-in-river, Story 4.5): on the real map its flag leads to
 * what it counts, and "Nothing here yet." stands beside no number.
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import { back, crumbs, enter, goTo, NOTES, opened, rig, river, settle } from "@/test/river-map-rig";
import { growRiver, resetRiverFixture } from "../../../../dev/river-fixture";
import { placesFixture } from "../../../../dev/river-places-fixture";
import { DriveLookContext } from "../drive-marks";
import { FACE_FILTER, FEATURE_STONE, TOPIC_LIST } from "../pressed";
import { NO_TOPS, RiverStoneFace } from "../river-stone-face";
import type { PlaceFace, PlaceVm } from "./contract";

beforeAll(() => Promise.all([FEATURE_STONE, FACE_FILTER].map((part) => part.load())));
afterEach(() => {
  resetCoreClientForTest();
  resetRiverFixture();
  vi.restoreAllMocks();
});

/** An empty folder of the fixture. */
const BARE = nodeLink("tgdrive", "n-inbox");
const NOTHING = "Nothing here yet.";

/** The fixture's places, `id` in the empty folder with `face` instead of some of its own. */
const inBare = (id: string, face: Partial<PlaceFace> = {}, link = BARE): PlaceVm[] =>
  placesFixture(0).map((place) =>
    place.id === id ? { ...place, folders: [link], face: { ...place.face, ...face } } : place,
  );
const there = async () => {
  await waitFor(() => expect(crumbs()).toEqual(["All drives", "Inbox"]));
  await settle();
};
const rows = () =>
  [...river().querySelectorAll<HTMLElement>("[data-place-row]")].map((row) => row.dataset.placeRow);

it("leads by its flag to what the flag counts, and each can be dealt with there", async () => {
  rig();
  const see = vi.fn(async () => null);
  const [first, ...others] = placesFixture(0).find(({ id }) => id === "notifications")?.face
    .rows as PlaceFace["rows"];
  const act = { id: "see", label: "Mark seen", run: see };
  await opened({
    places: inBare("notifications", { rows: [{ ...first, acts: [act] }, ...others] }),
  });
  await settle(100);
  goTo("Notifications");
  await there();
  expect(river()).toHaveTextContent("2 new");
  expect(rows()).toEqual(["sync:conflict", "recording:saved", "update"]);
  expect(river()).not.toHaveTextContent(NOTHING);
  const list = within(river()).getByRole("list", { name: "Notifications entries" });
  fireEvent.click(within(list).getAllByRole("button", { name: /^Mark seen/ })[0]);
  await waitFor(() => expect(see).toHaveBeenCalledOnce());
});

it("has them whichever way a person came, and keys lead into them", async () => {
  rig();
  await opened({ places: inBare("notifications") });
  await settle(100);
  // The strip comes with the first feature that stands on the map.
  await enter("Inbox").catch(() => {});
  await there();
  expect(rows()).toHaveLength(3);
  const stone = river().querySelector<HTMLElement>("[data-stone-button]") as HTMLElement;
  stone.focus();
  fireEvent.keyDown(stone, { key: "ArrowDown" });
  expect(document.activeElement).toHaveAttribute("data-place-row", "sync:conflict");
});

it("brings a person back to the row they left by", async () => {
  rig();
  await opened({ places: inBare("notifications") });
  await settle(100);
  goTo("Notifications");
  await there();
  const saved = river().querySelector<HTMLElement>('[data-place-row="recording:saved"]');
  fireEvent.keyDown(saved as HTMLElement, { key: "Enter" });
  await screen.findByRole("heading", { name: "Recordings" });
  fireEvent.click(back());
  await there();
  const again = () => river().querySelector('[data-place-row="recording:saved"]');
  await waitFor(() => expect(again()).toHaveFocus());
  expect(again()?.closest(".place-row")).toHaveAttribute("data-returned");
});

it("says in the feature's own words that there is nothing, and its lines are said once", async () => {
  rig();
  const { view } = await opened({ places: inBare("notifications", { rows: [] }) });
  await settle(100);
  goTo("Notifications");
  await there();
  expect(river()).toHaveTextContent("Nothing needs you.");
  expect(river()).not.toHaveTextContent(NOTHING);
  view.unmount();

  resetCoreClientForTest();
  rig();
  const part = { id: "sum", title: "Today", detail: "12 thousand", part: "sum" };
  await opened({
    places: inBare("notifications", { rows: [part], empty: "No log is known." }),
  });
  await settle(100);
  goTo("Notifications");
  await there();
  expect(within(river()).getByRole("button", { name: /Today/ })).toBeInTheDocument();
  expect(rows()).toEqual([]);
  expect(river()).not.toHaveTextContent("No log is known.");
  expect(river()).not.toHaveTextContent(NOTHING);
});

it("speaks of this drive alone, in the count and in the rows, and says that there is more", async () => {
  rig();
  const all = inBare("notifications");
  const place = all.find(({ id }) => id === "notifications") as PlaceVm;
  const [first] = place.face.rows;
  const here = (rows: PlaceFace["rows"], text: string) =>
    all.map((one) =>
      one !== place
        ? one
        : {
            ...one,
            within: () => ({
              reading: { ...one.reading, text },
              face: { ...one.face, rows },
            }),
          },
    );
  const line =
    "There is more that is not about this folder’s drive. It is under All of Notifications.";
  const { view } = await opened({ places: here([first], "1 new") });
  await settle(100);
  await enter("Inbox").catch(() => {});
  await there();
  expect(within(river()).getByText("1 new")).toBeInTheDocument();
  expect(rows()).toEqual(["sync:conflict"]);
  expect(within(river()).getByText(line)).toBeInTheDocument();
  fireEvent.click(within(river()).getByRole("button", { name: "All of Notifications" }));
  await screen.findByRole("heading", { name: "Notifications" });
  expect(rows()).toHaveLength(3);
  view.unmount();

  resetCoreClientForTest();
  rig();
  const { view: allHere } = await opened({ places: here(place.face.rows, "2 new") });
  await settle(100);
  goTo("Notifications");
  await there();
  expect(rows()).toHaveLength(3);
  expect(within(river()).queryByText(line)).toBeNull();
  allHere.unmount();

  resetCoreClientForTest();
  rig();
  const driveRow = { id: "versions:tgdrive", title: "tgdrive", detail: "None due" };
  const otherDrive = { id: "versions:neuradrive", title: "neuradrive", detail: "None due" };
  const versions = (allRows: PlaceFace["rows"]) =>
    inBare("notifications", { rows: allRows, empty: "No drive is on this device." }).map((one) =>
      one.id !== "notifications"
        ? one
        : {
            ...one,
            within: () => ({
              reading: one.reading,
              face: {
                ...one.face,
                rows: [{ ...driveRow, part: driveRow.id }],
              },
            }),
          },
    );
  const { view: onlyOne } = await opened({ places: versions([driveRow]) });
  await settle(100);
  goTo("Notifications");
  await there();
  expect(river()).not.toHaveTextContent("No drive is on this device.");
  expect(within(river()).queryByText(line)).toBeNull();
  onlyOne.unmount();

  resetCoreClientForTest();
  rig();
  await opened({ places: versions([driveRow, otherDrive]) });
  await settle(100);
  goTo("Notifications");
  await there();
  expect(river()).not.toHaveTextContent("No drive is on this device.");
  expect(within(river()).getByText(line)).toBeInTheDocument();
});

it.each([
  [
    "pointer",
    (row: HTMLElement) => fireEvent.pointerEnter(row.closest(".place-bare") as Element),
    (row: HTMLElement) => fireEvent.pointerLeave(row.closest(".place-bare") as Element),
  ],
  ["focus", (row: HTMLElement) => row.focus(), (row: HTMLElement) => row.blur()],
])("keeps the rows under somebody's %s when a file comes, and gives the folder its list after it", async (_, come, go) => {
  const transport = rig();
  await opened({ places: inBare("notifications") });
  await settle(100);
  goTo("Notifications");
  await there();
  const row = () => river().querySelector('[data-place-row="recording:saved"]') as HTMLElement;
  const it = row();
  act(() => void come(it));
  growRiver.file("n-inbox", "f-came", "Came later", "2026-12-28");
  act(() => transport.emit([], true));
  await waitFor(() => expect(river()).toHaveTextContent("1 file"));
  await settle(100);
  expect(row()).toBe(it);
  act(() => void go(it));
  await screen.findByRole("list", { name: "Inbox entries" });
  expect(rows()).toEqual([]);
  expect(river()).toHaveTextContent("Came later");
});

it("leaves a folder its own list and its filter", async () => {
  rig();
  const { view } = await opened({ places: inBare("notifications") });
  await settle(100);
  goTo("Notifications");
  await there();
  expect(rows()).toHaveLength(3);
  fireEvent.click(within(river()).getByRole("button", { name: "Filter in Inbox" }));
  fireEvent.change(within(river()).getByRole("textbox", { name: "Filter Inbox" }), {
    target: { value: "nobody" },
  });
  await waitFor(() => expect(river()).toHaveTextContent("Nothing matches this filter."));
  expect(rows()).toEqual([]);
  view.unmount();

  resetCoreClientForTest();
  rig();
  await opened({ places: inBare("notifications", {}, NOTES) });
  await act(async () => {});
  goTo("Notifications");
  await screen.findByRole("list", { name: "Notes entries" });
  expect(rows()).toEqual([]);
  expect(within(river()).getByRole("button", { name: "All of Notifications" })).toBeInTheDocument();
});

it("gives the strip its height when a feature has choices, and scrolls the rows in what is left", async () => {
  rig();
  const choices: PlaceFace["choices"] = [
    {
      id: "span",
      label: "Show",
      value: "week",
      options: [
        { id: "day", label: "Day" },
        { id: "week", label: "Week" },
      ],
      choose: () => {},
    },
  ];
  await opened({ places: inBare("notifications", { choices }) });
  await settle(100);
  goTo("Notifications");
  await there();
  expect(river().querySelector(".place-strip[data-asks]")).not.toBeNull();
  const list = river().querySelector<HTMLElement>(".place-bare .place-rows");
  expect(list?.style.minHeight).toBe("0px");
  const css = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), "places.css"), "utf8");
  expect(css).toMatch(/\.place-bare\s*\{[^}]*flex:\s*1\s+1\s+0%/);
});

it("yields to a loading topic or an open notebook shelf on an empty folder", async () => {
  const bare = vi.fn(() => <p data-testid="bare-rows">feature rows</p>);
  const finder = {
    text: "",
    setText: () => {},
    scope: "collection" as const,
    setScope: () => {},
    sort: "updated",
    setSort: () => {},
    priorities: [],
    tags: [],
    excludedTags: [],
    properties: [],
    setPriorities: () => {},
    setTags: () => {},
    setExcludedTags: () => {},
    setProperties: () => {},
    clear: () => {},
    searching: false,
    notice: null,
    results: {
      status: "ready" as const,
      hits: [],
      count: 0,
      next: null,
      error: null,
      partial: null,
      slow: [],
      key: "k",
      first: null,
    },
    loadMore: () => {},
    retry: () => {},
    refresh: () => {},
  };
  const baseStone = {
    node: {
      id: "n-1",
      kind: "Collection" as const,
      title: "Empty",
      link: BARE,
      tag: null,
      priority: "normal" as const,
    },
    role: "current" as const,
    bank: null,
    tagged: false,
    view: { mode: "records" as const, rows: 10, sort: "updated", stored: false },
    collections: 0,
    entries: 0,
    rows: [],
    hidden_nodes: 0,
    below_priority: 0,
    hidden_edges: 0,
    unfolded: false,
  };
  const shared = {
    atlas: null,
    overviews: [],
    bounds: { left: 0, top: 0, width: 480, height: 480 },
    measure: () => {},
    cutout: "rock-boulder",
    root: false,
    hasChildren: false,
    selectedRow: null,
    finder: finder as never,
    filterOpen: false,
    tops: { current: NO_TOPS },
    bare,
    reveal: null,
    onRevealed: () => {},
    onToggleFilter: () => {},
    onToggleDrive: () => {},
    windowsOpen: false as const,
    onInspectStone: () => {},
    onOpenRow: () => {},
    onPickHit: () => {},
  };

  // Topic whose group list is still loading (`coming === true`): never flash `bare`.
  vi.spyOn(TOPIC_LIST, "get").mockReturnValue(null);
  vi.spyOn(TOPIC_LIST, "load").mockImplementation(() => new Promise(() => {}));
  const topicView = render(
    <ul>
      <RiverStoneFace {...shared} stone={{ ...baseStone, node: { ...baseStone.node, tag: "t" } }} />
    </ul>,
  );
  expect(screen.getByText("Reading files…")).toBeInTheDocument();
  expect(bare).not.toHaveBeenCalled();
  topicView.unmount();

  // Notebook with an active shelf (`Shelf !== null`): shelf stands, not `bare`.
  const FakeShelf = () => <div data-testid="book-shelf">Shelf</div>;
  const FakeNotebook = ({ onNotebook }: { onNotebook(book: unknown): void }) => {
    useEffect(() => {
      onNotebook({ view: "shelf", notebook: {}, Shelf: FakeShelf, openPage: () => {} });
    }, [onNotebook]);
    return null;
  };
  const pages = { loadNotebook: async () => FakeNotebook };
  render(
    <DriveLookContext.Provider
      value={{ atlas: null, hidden: [], icons: new Map(), pages: pages as never }}
    >
      <ul>
        <RiverStoneFace
          {...shared}
          stone={baseStone}
          notebook={{ at: { server: "s", domain: "d", node: "n" }, onPress: () => ({}) as never }}
        />
      </ul>
    </DriveLookContext.Provider>,
  );
  await screen.findByTestId("book-shelf");
  expect(screen.queryByTestId("bare-rows")).toBeNull();
});
