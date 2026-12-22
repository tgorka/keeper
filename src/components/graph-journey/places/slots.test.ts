/**
 * Flags and stones on one map (epic-journey-places, JP/AD-4; E06-REQ-01, E06-REQ-04): at every size,
 * with every subset of flags, in each landscape, with and without incoming links and the inspector,
 * no flag meets a stone, the topline or the pager, and nothing leaves the map.
 */
import { describe, expect, it } from "vitest";
import { RIVER_DOMAIN, RIVER_IDS, riverFrame } from "../../../../dev/river-fixture";
import {
  journeyBounds,
  journeyPlacement,
  LANDSCAPES,
  type LandscapeId,
  type PlacedStone,
  type Rect,
} from "../layout";
import { type FlagBox, type PlacesAsk, placesLayout, TOPLINE_BOTTOM } from "./slots";

const target = { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain };

/** A landscape's stones by where they stand: as many children as its bank holds, three sources. */
function stonesOf(id: LandscapeId) {
  const landscape = LANDSCAPES[id];
  const one = journeyPlacement(
    riverFrame({ target, focus: RIVER_IDS.notes, page_size: landscape.right.length }),
    landscape,
  );
  const [river, parent] = ["river", "parent"].map((place) => one.find((p) => p.place === place));
  if (river === undefined || parent === undefined) throw new Error("the fixture lost a stone");
  const named = (name: string): PlacedStone["stone"] => ({
    ...parent.stone,
    node: { ...parent.stone.node, id: name },
  });
  return {
    river,
    parent,
    children: landscape.right.map(
      (slot, i): PlacedStone => ({ stone: named(`child-${i}`), place: "right", slot }),
    ),
    sources: landscape.sources.map(
      (slot, i): PlacedStone => ({ stone: named(`source-${i}`), place: "source", slot }),
    ),
  };
}

const STONES = Object.fromEntries(
  (Object.keys(LANDSCAPES) as LandscapeId[]).map((id) => [id, stonesOf(id)]),
) as Record<LandscapeId, ReturnType<typeof stonesOf>>;

const meet = (a: Rect, b: Rect) =>
  a.left < b.left + b.width - 1e-6 &&
  b.left < a.left + a.width - 1e-6 &&
  a.top < b.top + b.height - 1e-6 &&
  b.top < a.top + a.height - 1e-6;
const inside = (box: Rect, width: number, bottom: number) =>
  box.left >= 0 &&
  box.top >= 0 &&
  box.left + box.width <= width + 1e-6 &&
  box.top + box.height <= bottom + 1e-6;

const WIDTHS = [
  320, 390, 480, 630, 631, 700, 768, 800, 801, 900, 1020, 1021, 1100, 1180, 1360, 1500, 1920, 2560,
];
const HEIGHTS = [560, 600, 630, 700, 780, 900, 1080, 1440];
const SUBSETS = Array.from({ length: 31 }, (_, i) =>
  Array.from({ length: 5 }, (_, slot) => ((i + 1) & (1 << slot)) !== 0),
);

/**
 * How tall the open inspector is, read from the running River (22 December 2026): its facts are in
 * one line on a wide map and in two up to 960 px, and all of its properties take up to 357 px, never
 * more than 54 % of the map (`.journey-water-inner`). The last is as low as the map can get.
 */
const inspectors = (width: number, height: number) => {
  if (width <= 630) return [0];
  const all = Math.min(357, Math.floor(height * 0.54));
  return [0, width > 960 ? 130 : 231, all, Math.floor(height * 0.54)];
};
/**
 * What must be left over the inspector for the current stone's 260×200 between the flags; a narrow
 * map has a third source over that stone, not beside it.
 */
const enough = (width: number) => (width > 800 ? 330 : 375);

/** The body is never lower (`river.css`), so a narrow window's map is not either. */
const desktop = (width: number, height: number) => width > 800 || (width > 630 && height >= 630);

describe("flags and stones never meet", () => {
  for (const id of Object.keys(LANDSCAPES) as LandscapeId[]) {
    it(`in ${LANDSCAPES[id].title}, at any size, with any flags up`, () => {
      const { river, parent, children, sources } = STONES[id];
      const wrong = new Set<string>();
      let looked = 0;
      for (const width of WIDTHS) {
        for (const height of HEIGHTS) {
          for (const bottomReserve of new Set(inspectors(width, height))) {
            for (const incoming of [0, 1, 3]) {
              for (const filled of SUBSETS) {
                const ask: PlacesAsk = {
                  width,
                  height,
                  filled,
                  rightSlots: children.length,
                  sources: incoming > 0,
                  bottomReserve,
                };
                const { flags, room } = placesLayout(ask);
                const at = `${width}×${height}, ${bottomReserve} for the inspector, ${incoming} sources, ${filled.map(Number).join("")}`;
                const say = (what: string) => wrong.add(`${what} at ${at}`);
                if (room === null) {
                  say("no room");
                  continue;
                }
                if (flags.some((flag, slot) => (flag !== null) !== filled[slot]))
                  say("the wrong flags are up");
                const foot = height - bottomReserve;
                const inspector = { left: 0, top: foot, width, height: bottomReserve };
                const roomy = desktop(width, height) && foot >= enough(width);
                const up = flags.filter((flag): flag is FlagBox => flag !== null);
                const topline = { left: 0, top: 0, width, height: TOPLINE_BOTTOM };
                // A phone has the search field and Options at its foot (`river-controls.css`).
                const bar = { left: 0, top: height - 44, width, height: 34 };
                for (const [i, flag] of up.entries()) {
                  if (!inside(flag, width, foot)) say("a flag leaves the map");
                  if (meet(flag, topline)) say("a flag meets the topline");
                  if (meet(flag, inspector)) say("a flag meets the inspector");
                  if (width <= 630 && meet(flag, bar)) say("a flag meets the bar at the foot");
                  if (up.slice(i + 1).some((other) => meet(flag, other))) say("two flags meet");
                }
                if (roomy && room.river.bottom - room.river.top < 200)
                  say("the current stone's room is low");
                for (const held of new Set([0, 1, 2, room.right.slots])) {
                  if (held > room.right.slots) continue;
                  const placed = [
                    river,
                    parent,
                    ...children.slice(0, held),
                    ...sources.slice(0, incoming),
                  ];
                  for (const expanded of [true, false]) {
                    looked += 1;
                    const boxes = journeyBounds(
                      placed,
                      width,
                      height,
                      expanded,
                      bottomReserve,
                      room,
                    );
                    if (boxes.size !== placed.length) say("a stone has no box");
                    const stones = placed.map(({ stone, place }) => ({
                      place,
                      name: stone.node.id,
                      box: boxes.get(stone.node.id) as Rect,
                    }));
                    const bank = stones.filter(({ place }) => place === "right");
                    if (bank.length > 0) {
                      const left = Math.min(...bank.map(({ box }) => box.left));
                      const end = Math.max(...bank.map(({ box }) => box.left + box.width));
                      const last = Math.max(...bank.map(({ box }) => box.top + box.height));
                      const pager =
                        width > 630
                          ? {
                              left: (left + end) / 2 - 130,
                              top: Math.min(foot - 36, last + 8),
                              width: 260,
                              height: 34,
                            }
                          : { left: width - 270, top: 226, width: 260, height: 34 };
                      if (up.some((flag) => meet(flag, pager))) say("a flag meets the pager");
                      if (width > 630 && bank.some(({ box }) => meet(box, pager)))
                        say("a child meets the pager");
                    }
                    for (const { place, name, box } of stones) {
                      if (up.some((flag) => meet(flag, box))) say(`a flag meets ${name}`);
                      if (!inside(box, width, foot)) say(`${name} leaves the map`);
                      if (width <= 630) continue;
                      if (meet(box, topline)) say(`${name} meets the topline`);
                      const keeps =
                        place === "river"
                          ? room.river
                          : place === "right"
                            ? room.right
                            : name === "source-2"
                              ? { top: TOPLINE_BOTTOM, bottom: foot }
                              : room.left;
                      if (box.top < keeps.top - 1e-6 || box.top + box.height > keeps.bottom + 1e-6)
                        say(`${name} leaves its room`);
                      if (
                        place === "river" &&
                        expanded &&
                        roomy &&
                        (box.width < 260 || box.height < 200)
                      )
                        say(
                          `the current stone is ${Math.round(box.width)}×${Math.round(box.height)}`,
                        );
                      if (
                        expanded &&
                        stones.some((other) => other.name !== name && meet(box, other.box))
                      )
                        say(`${name} meets a stone`);
                    }
                  }
                }
              }
            }
          }
        }
      }
      expect(looked).toBeGreaterThan(50_000);
      expect([...wrong].slice(0, 25)).toEqual([]);
    }, 60_000);
  }
});

describe("a slot is the pin's for good (E06-REQ-04)", () => {
  const ask: PlacesAsk = {
    width: 1500,
    height: 900,
    filled: [true, true, true, true, true],
    rightSlots: 4,
    sources: false,
    bottomReserve: 0,
  };

  it("leaves every other flag where it is when one comes down", () => {
    const all = placesLayout(ask).flags;
    for (let slot = 0; slot < 5; slot += 1) {
      const without = placesLayout({ ...ask, filled: ask.filled.map((_, i) => i !== slot) }).flags;
      expect(without).toEqual(all.map((box, i) => (i === slot ? null : box)));
    }
  });

  it("stands each flag at its spot: DESIGN.md's centres, full on a wide map", () => {
    const at = placesLayout(ask).flags.map((box) =>
      box === null
        ? null
        : [
            box.form,
            Math.round((1000 * (box.left + box.width / 2)) / ask.width) / 10,
            Math.round((1000 * (box.top + box.height / 2)) / ask.height) / 10,
          ],
    );
    expect(at).toEqual([
      ["full", 13.4, 18.6],
      ["full", 86.4, 17.2],
      ["full", 14.3, 83],
      ["full", 85.4, 84],
      ["full", 49, 89],
    ]);
  });

  it("is compact with the inspector, incoming links or a narrow map, and one row on a phone", () => {
    const forms = (over: Partial<PlacesAsk>) =>
      new Set(placesLayout({ ...ask, ...over }).flags.map((box) => box?.form));
    expect(forms({ sources: true })).toEqual(new Set(["compact"]));
    expect(forms({ bottomReserve: 168 })).toEqual(new Set(["compact"]));
    expect(forms({ width: 1020 })).toEqual(new Set(["compact"]));
    const phone = placesLayout({ ...ask, width: 390, height: 800 }).flags;
    expect(phone.map((box) => box?.form)).toEqual(Array(5).fill("phone"));
    expect(new Set(phone.map((box) => box?.top)).size).toBe(1);
    expect(phone.every((box) => box?.width === 48 && box.height === 48)).toBe(true);
  });

  it("reserves nothing with no flag up", () => {
    expect(placesLayout({ ...ask, filled: [] })).toEqual({
      flags: [null, null, null, null, null],
      room: null,
    });
    const { room } = placesLayout({ ...ask, filled: [true, false, false, false, false] });
    expect(room?.right.slots).toBe(4);
    expect(room?.river.bottom).toBe(896);
  });
});
