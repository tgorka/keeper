/** The map's own places (E06-REQ-20, E06-REQ-30, E06-REQ-31): what each row says and does. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RIVER_DOMAIN } from "../../../../dev/river-fixture";
import { placesFixture } from "../../../../dev/river-places-fixture";
import { LIGHTS } from "../ambience.ts";
import { driveKey } from "../atlas";
import { NO_QUESTION, type SearchQuestion } from "../search-question";
import type { Pin, PlaceReading, PlaceRow, PlaceVm } from "./contract";
import type { KeptAnswer } from "./kept-search";
import { newSearch } from "./kept-search-stone";
import {
  type MapSettings,
  pinsPlace,
  type SearchesPlaceInput,
  searchesPlace,
  withMapSettings,
} from "./own";
import { askingFirst, searchesFace, settingsFace, withSettings } from "./own-faces";
import type { PinSources } from "./pins";
import { type PinActs, pinsFace } from "./pins-stone";

const words = (text: string, more: Partial<SearchQuestion> = {}): SearchQuestion => ({
  ...NO_QUESTION,
  text,
  ...more,
});
const ready = (count: number, fresh: number): KeptAnswer => {
  const links = Array.from({ length: count }, (_, i) => `keeper://d/tgdrive/node/${i}`);
  return { status: "ready", count, more: false, links, fresh: links.slice(0, fresh) };
};
const lines = ({ face }: PlaceVm) => face.rows.map(({ title, detail }) => `${title} | ${detail}`);
const run = (row: PlaceRow | undefined, act: string) =>
  row?.acts?.find(({ id }) => id === act)?.run();
const follow = ({ target }: PlaceRow) => {
  if (target?.to === "elsewhere") target.run();
};

const place = (id: string): Pin => ({ kind: "place", id });
/** The features this window shows, each with what it says. */
const showing = (
  says: Record<string, PlaceReading>,
  more: Partial<PinSources> = {},
): PinSources => ({
  places: new Map(
    Object.entries(says).map(([id, reading]) => [
      id,
      {
        ...(placesFixture(0)[0] as PlaceVm),
        id,
        title: id.charAt(0).toUpperCase() + id.slice(1),
        reading,
      },
    ]),
  ),
  link: () => undefined,
  searches: [],
  searchReading: () => ({ tone: "quiet", text: "" }),
  here: { place: null, search: null, links: [] },
  ...more,
});
const quiet: PlaceReading = { tone: "quiet", text: "" };

describe("Searches", () => {
  const harbor = newSearch(words("harbor"));
  const fees = newSearch(
    words("berth fee", {
      drives: [driveKey(RIVER_DOMAIN)],
      under: { id: "n-work", title: "Work" },
    }),
    "Fees",
  );
  const act = { keep: vi.fn(), forget: vi.fn(() => "No."), open: vi.fn() };
  const asked = (more: Partial<SearchesPlaceInput>): SearchesPlaceInput => ({
    searches: [harbor, fees],
    answers: { [harbor.id]: ready(24, 2), [fees.id]: ready(1, 0) },
    recent: [
      { question: words("crane"), found: 3 },
      { question: words("harbor"), found: 24 },
    ],
    ...act,
    ...more,
  });
  const place = (more: Partial<SearchesPlaceInput> = {}) =>
    searchesPlace(asked(more), searchesFace(asked(more)));
  beforeEach(() => vi.clearAllMocks());

  it("lists the kept first, each with its reading and what it asks, then the recent ones", async () => {
    const vm = place();
    expect(lines(vm)).toEqual([
      "harbor | 2 new",
      "Fees | 1 result · berth fee · Only under Work",
      "crane | Recent · 3 results",
    ]);
    const named = place({ commands: { [`search:${fees.id}`]: "fees" } });
    expect(lines(named)[1]).toBe("Fees | 1 result · /fees · berth fee · Only under Work");
    const [first, second, third] = vm.face.rows;
    expect(first).toMatchObject({ fresh: true, target: { to: "search", id: harbor.id } });
    expect(second).toMatchObject({ fresh: false, drive: RIVER_DOMAIN });
    expect(await run(first, "forget")).toBe("No.");
    expect(act.forget).toHaveBeenCalledWith(harbor.id);
    run(third, "keep");
    expect(act.keep).toHaveBeenCalledWith(words("crane"));
    follow(third);
    expect(act.open).toHaveBeenCalledWith(words("crane"));
  });

  it("names the drives a search asks when they are several, which one mark cannot say", () => {
    const both = newSearch(
      words("mooring", { drives: [driveKey(RIVER_DOMAIN), "https://hq.example neuradrive"] }),
    );
    const [row] = place({ searches: [both], answers: {}, recent: [] }).face.rows;
    expect(row).toMatchObject({ drive: null });
    expect(row?.detail).toContain("Only in tgdrive and neuradrive");
  });

  it("says on its flag where something is new, else how many are kept", () => {
    expect(place().reading).toMatchObject({ tone: "fresh", text: "New in 1 search" });
    // Not asked yet, or not whole: neither is news.
    expect(place({ answers: {} }).reading).toMatchObject({ tone: "quiet", text: "2 kept" });
    const nothing = place({ searches: [], recent: [] });
    expect(nothing.reading.text).toBe("None kept");
    expect(nothing.face.rows).toEqual([]);
    expect(nothing.face.empty).not.toBe("");
  });

  it("has its reading before what stands on its stone has come", () => {
    expect(searchesPlace(asked({}), null)).toMatchObject({
      reading: { text: "New in 1 search" },
      face: { lead: null, rows: [] },
    });
  });

  it("forgets one that is pinned on the second press alone", () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const forget = vi.fn(() => null);
    const press = askingFirst((id) => id !== "no pin", forget);
    expect(press("no pin")).toBeNull();
    expect(forget).toHaveBeenCalledTimes(1);
    expect(press("a")).toMatch(/its pin goes with it/);
    // Another's first press is no second one of this.
    expect(press("b")).toMatch(/its pin goes with it/);
    expect(press("a")).toMatch(/its pin goes with it/);
    expect(forget).toHaveBeenCalledTimes(1);
    expect(press("a")).toBeNull();
    expect(forget).toHaveBeenLastCalledWith("a");
    // A question left standing is asked again.
    expect(press("a")).toMatch(/its pin goes with it/);
    vi.advanceTimersByTime(60_000);
    expect(press("a")).toMatch(/its pin goes with it/);
    vi.useRealTimers();
  });
});

describe("Pins", () => {
  const acts = () => ({ giveFlag: vi.fn(), lower: vi.fn(() => "No."), unpin: vi.fn() });
  const stone = (
    doc: { pins: (Pin | null)[]; more?: Pin[] },
    sources: PinSources,
    on: PinActs = acts(),
  ) => pinsPlace(doc, pinsFace(doc, sources, { current: on }));
  const labels = (row: PlaceRow) => row.acts?.map(({ label }) => label);

  it("says of each what it says now and where its flag is, and unpins every one", async () => {
    const act = acts();
    const vm = stone(
      {
        // Activity is of a feature that has its flag in keeper's main window alone.
        pins: [place("recordings"), null, null, null, place("activity")],
        more: [place("messages"), place("jobs")],
      },
      showing({
        recordings: { tone: "live", text: "12:41" },
        messages: { tone: "fresh", text: "3 new" },
      }),
      act,
    );
    expect(lines(vm)).toEqual([
      "Recordings | 12:41 · Flag 1",
      "Activity | Not in this window · Flag 5",
      "Messages | 3 new",
      "Jobs | Not in this window",
    ]);
    expect(vm).toMatchObject({ title: "Pins", reading: { text: "4 pins" } });
    expect(vm.face.rows.map(({ target }) => target)).toEqual([
      { to: "place", id: "recordings" },
      undefined,
      { to: "place", id: "messages" },
      undefined,
    ]);
    expect(vm.face.rows.map(labels)).toEqual([
      ["Take the flag down", "Unpin"],
      ["Take the flag down", "Unpin"],
      ["Give it a flag", "Unpin"],
      ["Unpin"],
    ]);
    // A refusal is said above the map, so the stone does not say it again.
    expect(await run(vm.face.rows[1], "lower")).toBeNull();
    expect(act.lower).toHaveBeenCalledWith(4);
    await run(vm.face.rows[2], "flag");
    expect(act.giveFlag).toHaveBeenCalledWith({ pin: place("messages"), title: "Messages" });
    await run(vm.face.rows[3], "unpin");
    expect(act.unpin).toHaveBeenCalledWith(place("jobs"));
  });

  it("says that nothing is pinned, and how to pin", () => {
    const vm = stone({ pins: [null, null, null, null, null] }, showing({}));
    expect(vm.reading.text).toBe("No pins");
    expect(vm.face).toMatchObject({ rows: [], lead: null });
    expect(vm.face.empty).toMatch(/^Nothing is pinned yet\. Pin /);
  });

  it("says how many there are before what stands on its stone has come", () => {
    const vm = pinsPlace({ pins: [null, place("jobs")] }, null);
    expect(vm).toMatchObject({ reading: { text: "1 pin" }, face: { lead: null, rows: [] } });
  });

  it("keeps the order of the slots, then that of pinning, and the drive of a search of one", () => {
    const one = newSearch(words("fee", { drives: [driveKey(RIVER_DOMAIN)] }));
    const all = newSearch(words("crane"));
    const link = "keeper://d/tgdrive/node/a";
    const { rows } = stone(
      {
        pins: [null, { kind: "search", id: one.id }, null, { kind: "search", id: all.id }, null],
        more: [
          { kind: "node", link, title: "A", folder: false },
          { kind: "search", id: "forgotten" },
        ],
      },
      showing({}, { link: () => "failed", searches: [all, one] }),
    ).face;
    expect(rows.map(({ title }) => title)).toEqual(["fee", "crane", "A", "A kept search"]);
    expect(rows.map(({ drive }) => drive)).toEqual([RIVER_DOMAIN, null, null, null]);
    // It could not be found just now: the next press may find it.
    expect(rows[2]).toMatchObject({
      detail: "keeper could not find it just now",
      target: { to: "file", link },
    });
  });
});

describe("Settings with the map's own", () => {
  const settings = placesFixture(0).find(({ id }) => id === "settings") as PlaceVm;
  const FLOWN = { pins: [place("recordings")], more: [place("messages")] };
  const own = (more: Partial<MapSettings> = {}): MapSettings => ({
    light: "soft-shade",
    lights: LIGHTS,
    setLight: vi.fn(),
    motion: true,
    toggleMotion: vi.fn(),
    pins: pinsPlace(
      FLOWN,
      pinsFace(FLOWN, showing({ recordings: quiet, messages: quiet }), { current: null }),
    ),
    ...more,
  });
  const stands = (settings: PlaceVm | null, map: MapSettings) =>
    withMapSettings(settings, map, settingsFace(settings, map));
  const choice = (vm: PlaceVm, id: string) => {
    const found = vm.face.choices?.find((one) => one.id === id);
    if (found === undefined) throw new Error(`no choice ${id}`);
    return found;
  };
  afterEach(() => vi.restoreAllMocks());

  it("puts light, motion and the flags that are up before keeper's sections", () => {
    const map = own();
    const vm = stands(settings, map);
    expect(vm.face.choices?.map(({ label }) => label)).toEqual(["Light", "Motion"]);
    expect(choice(vm, "light").options.map(({ label }) => label)).toEqual([
      "Soft shade",
      "Original",
      "Dusk",
    ]);
    expect(vm.face.rows.map(({ title }) => title)).toEqual([
      "Recordings",
      "Notifications",
      "Drives",
      "Recording",
    ]);
    expect(vm.face.links[0]).toMatchObject({
      title: "Pins",
      detail: "2 pins",
      target: { to: "place", id: "pins" },
    });
    // A press on it selects it, as on the other rows here.
    expect(vm.face.rows[0]).not.toHaveProperty("opens");
    choice(vm, "light").choose("dusk");
    expect(map.setLight).toHaveBeenCalledWith("dusk");
    choice(vm, "motion").choose("on");
    expect(map.toggleMotion).not.toHaveBeenCalled();
    choice(vm, "motion").choose("off");
    expect(map.toggleMotion).toHaveBeenCalledTimes(1);
  });

  it("says the light on the flag, and a press there changes it to the next", () => {
    const map = own({ light: "dusk" });
    const { reading } = stands(settings, map);
    expect(reading).toMatchObject({ tone: "quiet", text: "Dusk", icon: "moon" });
    expect(reading.act?.label).toBe("Change the light to Soft shade");
    expect(reading.act?.run()).toBeNull();
    expect(map.setLight).toHaveBeenCalledWith("soft-shade");
    expect(stands(settings, own()).reading.icon).toBe("sun");
  });

  it("says the light before what stands on its stone has come", () => {
    const vm = withMapSettings(settings, own(), null);
    expect(vm.reading.text).toBe("Soft shade");
    expect(vm.face).toEqual(settings.face);
  });

  it("keeps a warning of keeper's on the flag, and what it is about first", () => {
    const warning = { tone: "warn", text: "1 setting not applied", icon: "warning" } as const;
    const fault: PlaceRow = { id: "fault", title: "makidrive", tone: "warn", detail: "No." };
    const vm = stands(
      { ...settings, reading: warning, face: { ...settings.face, rows: [fault] } },
      own(),
    );
    expect(vm.reading).toEqual(warning);
    expect(vm.face.rows.map(({ title }) => title)).toEqual(["makidrive", "Recordings"]);
  });

  it("stands alone where keeper publishes none, with no flags where none can be put up", () => {
    const vm = stands(null, own({ pins: null }));
    expect(vm).toMatchObject({
      id: "settings",
      title: "Settings",
      reading: { text: "Soft shade" },
    });
    expect(vm.face.choices).toHaveLength(2);
    expect(vm.face.rows).toEqual([]);
    expect(vm.face.links).toEqual([]);
  });

  it("hides Light, Motion and pinned rows while Settings is drilled into a category", () => {
    const drilled: PlaceVm = {
      ...settings,
      face: {
        ...settings.face,
        crumb: "Notifications & dock",
        rows: [{ id: "open:sync", title: "Open Drives" }],
      },
    };
    const vm = stands(drilled, own());
    expect(vm.face.choices).toBeUndefined();
    expect(vm.face.rows.map(({ id }) => id)).toEqual(["open:sync"]);
    expect(vm.face.links).toEqual([]);
  });

  it("keeps the map's reading and choices on a folder-scoped within face", () => {
    const withFolder: PlaceVm = {
      ...settings,
      within: () => ({
        reading: settings.reading,
        face: { ...settings.face, rows: [{ id: "cat:notes", title: "Notes" }] },
        more: false,
      }),
    };
    const vm = withSettings(withFolder, own());
    const sub = vm.within?.(["alpha"]);
    expect(sub?.reading.text).toBe("Soft shade");
    expect(sub?.face.choices?.map(({ id }) => id)).toEqual(["light", "motion"]);
    expect(sub?.more).toBe(false);
  });
});
