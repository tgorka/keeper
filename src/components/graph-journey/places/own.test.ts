/** The map's own places (E06-REQ-20, E06-REQ-30, E06-REQ-31): what each row says and does. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { RIVER_DOMAIN } from "../../../../dev/river-fixture";
import { placesFixture } from "../../../../dev/river-places-fixture";
import { LIGHTS } from "../ambience.ts";
import { driveKey } from "../atlas";
import { NO_QUESTION, type SearchQuestion } from "../search-question";
import type { PlaceRow, PlaceVm } from "./contract";
import type { Flag } from "./flags";
import { type KeptAnswer, newSearch } from "./kept-search";
import { askingFirst, type MapSettings, pinsPlace, searchesPlace, withMapSettings } from "./own";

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

const flag = (slot: number, title: string, more: Partial<Flag> = {}): Flag => ({
  slot,
  key: title,
  title,
  icon: "mic",
  cloth: "red",
  reading: { tone: "quiet", text: "" },
  here: false,
  away: null,
  ...more,
});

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
  const place = (more: Partial<Parameters<typeof searchesPlace>[0]> = {}) =>
    searchesPlace({
      searches: [harbor, fees],
      answers: { [harbor.id]: ready(24, 2), [fees.id]: ready(1, 0) },
      recent: [
        { question: words("crane"), found: 3 },
        { question: words("harbor"), found: 24 },
      ],
      ...act,
      ...more,
    });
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

  it("forgets one whose flag is up on the second press alone", () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const forget = vi.fn(() => null);
    const press = askingFirst((id) => id !== "no flag", forget);
    expect(press("no flag")).toBeNull();
    expect(forget).toHaveBeenCalledTimes(1);
    expect(press("a")).toMatch(/flag is up/);
    // Another's first press is no second one of this.
    expect(press("b")).toMatch(/flag is up/);
    expect(press("a")).toMatch(/flag is up/);
    expect(forget).toHaveBeenCalledTimes(1);
    expect(press("a")).toBeNull();
    expect(forget).toHaveBeenLastCalledWith("a");
    // A question left standing is asked again.
    expect(press("a")).toMatch(/flag is up/);
    vi.advanceTimersByTime(60_000);
    expect(press("a")).toMatch(/flag is up/);
    vi.useRealTimers();
  });
});

describe("Pinned places", () => {
  it("says every slot, the empty ones too, and takes a flag down from its own", () => {
    const takeDown = vi.fn();
    const go = vi.fn();
    const flags = [flag(0, "Recordings"), null, flag(2, "Harbor plan", { away: "It is gone." })];
    const vm = pinsPlace({ flags, takeDown, go });
    expect(lines(vm)).toEqual([
      "Recordings | Left bank, above",
      "No flag | Right bank, above",
      "Harbor plan | Left bank, below · Not here now",
      "No flag | Right bank, below",
      "No flag | Near bank, middle",
    ]);
    expect(vm.reading.text).toBe("2 flags");
    run(vm.face.rows[2], "down");
    expect(takeDown).toHaveBeenCalledWith(2);
    follow(vm.face.rows[0]);
    expect(go).toHaveBeenCalledWith(0);
    expect(vm.face.rows[1].acts).toBeUndefined();
    expect(vm.face.rows[1].target).toBeUndefined();
  });

  it("does not call a slot empty when this window only cannot draw its flag", () => {
    const takeDown = vi.fn();
    const pins = [
      { kind: "place", id: "recordings" } as const,
      null,
      { kind: "node", link: "keeper://d/tgdrive/node/a", title: "Work", folder: true } as const,
      null,
      null,
    ];
    const vm = pinsPlace({ flags: [null, null, flag(2, "Work"), null, null], takeDown, pins });
    expect(lines(vm).slice(0, 3)).toEqual([
      "Recordings | Left bank, above · Not in this window",
      "No flag | Right bank, above",
      "Work | Left bank, below",
    ]);
    expect(vm.reading.text).toBe("2 flags");
    run(vm.face.rows[0], "down");
    expect(takeDown).toHaveBeenCalledWith(0);
  });
});

describe("Settings with the map's own", () => {
  const settings = placesFixture(0).find(({ id }) => id === "settings") as PlaceVm;
  const own = (more: Partial<MapSettings> = {}): MapSettings => ({
    light: "soft-shade",
    lights: LIGHTS,
    setLight: vi.fn(),
    motion: true,
    toggleMotion: vi.fn(),
    pins: pinsPlace({ flags: [flag(0, "Recordings")], takeDown: () => null }),
    ...more,
  });
  const choice = (vm: PlaceVm, id: string) => {
    const found = vm.face.choices?.find((one) => one.id === id);
    if (found === undefined) throw new Error(`no choice ${id}`);
    return found;
  };
  afterEach(() => vi.restoreAllMocks());

  it("puts light, motion and the flags that are up before keeper's sections", () => {
    const map = own();
    const vm = withMapSettings(settings, map);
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
      title: "Pinned places",
      detail: "1 flag",
      target: { to: "place", id: "pins" },
    });
    choice(vm, "light").choose("dusk");
    expect(map.setLight).toHaveBeenCalledWith("dusk");
    choice(vm, "motion").choose("on");
    expect(map.toggleMotion).not.toHaveBeenCalled();
    choice(vm, "motion").choose("off");
    expect(map.toggleMotion).toHaveBeenCalledTimes(1);
  });

  it("says the light on the flag, and a press there changes it to the next", () => {
    const map = own({ light: "dusk" });
    const { reading } = withMapSettings(settings, map);
    expect(reading).toMatchObject({ tone: "quiet", text: "Dusk", icon: "moon" });
    expect(reading.act?.label).toBe("Change the light to Soft shade");
    expect(reading.act?.run()).toBeNull();
    expect(map.setLight).toHaveBeenCalledWith("soft-shade");
    expect(withMapSettings(settings, own()).reading.icon).toBe("sun");
  });

  it("keeps a warning of keeper's on the flag, and what it is about first", () => {
    const warning = { tone: "warn", text: "1 setting not applied", icon: "warning" } as const;
    const fault: PlaceRow = { id: "fault", title: "makidrive", tone: "warn", detail: "No." };
    const vm = withMapSettings(
      { ...settings, reading: warning, face: { ...settings.face, rows: [fault] } },
      own(),
    );
    expect(vm.reading).toEqual(warning);
    expect(vm.face.rows.map(({ title }) => title)).toEqual(["makidrive", "Recordings"]);
  });

  it("stands alone where keeper publishes none, with no flags where none can be put up", () => {
    const vm = withMapSettings(null, own({ pins: null }));
    expect(vm).toMatchObject({
      id: "settings",
      title: "Settings",
      reading: { text: "Soft shade" },
    });
    expect(vm.face.choices).toHaveLength(2);
    expect(vm.face.rows).toEqual([]);
    expect(vm.face.links).toEqual([]);
  });
});
