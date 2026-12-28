/** Everything there is, each thing once, by the menu's own rule (all-in-river E04-REQ-01). */
import { afterEach, describe, expect, it } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { sidebarViews } from "@/components/layout/sidebar-pane";
import type { CapabilitiesVm } from "@/lib/ipc/client";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { hiddenViews, homeStore } from "@/lib/stores/home";
import { RIVER_VIEW } from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";
import { placesFixture } from "../../../dev/river-places-fixture";
import { allPlaces, type ListedPlace, nameOf, needing, STONE_OF } from "./all-places";

afterEach(() => {
  homeStore.getState().reset();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
});

const place = (id: string, title: string, said: Partial<PlaceVm["reading"]> = {}): PlaceVm => ({
  ...placesFixture(0)[0],
  id,
  title,
  reading: { tone: "quiet", text: "All quiet", ...said },
});

const DESKTOP = { ...DEFAULT_CAPABILITIES, trayIcon: true };
const MAC = {
  ...DESKTOP,
  nativeMenuBar: true,
  notes: true,
  recording: true,
  graphView: true,
} as CapabilitiesVm;
/** Devices as the registry's own tests have them, each with what its home hides. */
const DEVICES: [string, CapabilitiesVm, string[]][] = [
  ["a Mac with all of it", MAC, []],
  [
    "a Linux desktop, without the Graph view",
    { ...MAC, nativeMenuBar: false, graphView: false } as CapabilitiesVm,
    [],
  ],
  ["one that cannot record", { ...MAC, recording: false } as CapabilitiesVm, []],
  ["one that holds no notes", { ...MAC, notes: false } as CapabilitiesVm, []],
  [
    "one whose home hides chats and recording",
    MAC,
    ["inbox", "archive", "recording", "recordings"],
  ],
  ["one whose home hides the River", MAC, ["journey"]],
];

const here = (capabilities: CapabilitiesVm, hidden: string[], places: PlaceVm[] = []) => {
  capabilitiesStore.setState({ capabilities, hydrated: true });
  homeStore.getState().applyHome(homeVm({ hiddenViews: hidden }));
  const views = presentViews(
    shellRegistryStore.getState().registry,
    capabilitiesStore.getState(),
    hiddenViews(),
  );
  return allPlaces({ views, companion: false, places });
};
/** What the menu draws, but for the one row that is not in the list: `River`, in which every such list stands. */
const inMenu = (capabilities: CapabilitiesVm) =>
  sidebarViews(capabilities).filter(({ view }) => view !== RIVER_VIEW);
const things = ({ view, place }: ListedPlace) => [view, place].filter(Boolean).join(" ");

describe("all places", () => {
  it.each(
    DEVICES,
  )("are what the menu has on %s, in its order, but for River", (_, capabilities, hidden) => {
    const rows = here(capabilities, hidden);
    expect(rows.map(({ title }) => title)).toEqual(inMenu(capabilities).map(({ label }) => label));
    expect(rows.map(({ view }) => view)).toEqual(inMenu(capabilities).map(({ view }) => view));
    expect(rows.length).toBeGreaterThan(3);
  });

  it("have a view and its stone in one row, by the menu's name, and what is only on the map after them", () => {
    const stones = Object.values(STONE_OF).map((id) => place(id, `The stone ${id}`));
    const rows = here(MAC, [], [place("people", "People"), ...stones]);
    expect(rows.filter(({ view }) => view === "sync").map(things)).toEqual(["sync sync"]);
    expect(rows.find(({ view }) => view === "inbox")).toMatchObject({
      title: "Chats",
      place: "messages",
    });
    expect(rows.find(({ view }) => view === "approval")).toMatchObject({
      title: "Approvals",
      place: "drafts",
    });
    // Every stone once, whichever row it is in.
    const led = rows.flatMap((row) => row.place ?? []);
    expect(new Set(led).size).toBe(led.length);
    expect(led.sort()).toEqual(["people", ...Object.values(STONE_OF)].sort());
    expect(rows.slice(-2).map(({ title }) => title)).toEqual(["People", "The stone companion"]);
    expect(new Set(rows.map(({ key }) => key)).size).toBe(rows.length);
  });

  it("keep apart the module Inbox and the view Chats, whose ids are one", () => {
    const rows = here(MAC, [], [place("inbox", "Inbox", { text: "3 to review" })]);
    expect(rows.find(({ view }) => view === "inbox")).toMatchObject({
      title: "Chats",
      place: null,
    });
    expect(rows[rows.length - 1]).toMatchObject({ title: "Inbox", place: "inbox", view: null });
  });

  it("have the companion where the menu has it, and its stone in the same row", () => {
    const views = [{ id: "home", title: "Home", icon: "house" }];
    const river = { id: "journey", title: "River", icon: "waves-horizontal" };
    const settings = { id: "settings", title: "Settings", icon: "settings" };
    const titles = (all: typeof views) =>
      allPlaces({ views: all, companion: true, places: [] }).map(({ title }) => title);
    expect(titles([...views, river, settings])).toEqual(["Home", "Companion", "Settings"]);
    expect(titles([...views, settings])).toEqual(["Home", "Companion", "Settings"]);
    expect(titles(views)).toEqual(["Home", "Companion"]);
    const [row] = allPlaces({
      views: [],
      companion: true,
      places: [place("companion", "Companion")],
    });
    expect(things(row)).toBe("companion companion");
  });

  it("say the menu's words before the stone's, and how many need the person", () => {
    const rows = allPlaces({
      views: [
        { id: "approval", title: "Approvals", icon: "stamp" },
        { id: "bridges", title: "Bridges", icon: "cable" },
        { id: "sync", title: "Sync", icon: "folder-sync" },
      ],
      companion: false,
      places: [
        place("drafts", "Drafts", { tone: "warn", text: "1 to send" }),
        place("sync", "Sync", { tone: "warn", text: "Offline" }),
      ],
      marks: { approval: { tone: "warn", text: "2 pending" }, bridges: null },
    });
    expect(rows.map(nameOf)).toEqual(["Approvals, 2 pending", "Bridges", "Sync, Offline"]);
    expect(needing(rows)).toBe(2);
  });
});
