/**
 * The river map's pure layout (journey E02 S2): landscape by depth (E02-REQ-16), page size
 * (E02-REQ-47), the pager's copy (E02-REQ-14), Chart's slot keeping (E02-REQ-18) and zoom stops
 * (E02-REQ-19), and the keyboard map (E02-REQ-20).
 */
import { describe, expect, it } from "vitest";
import ASSETS from "@/assets/graph-journey/assets.json";
import type { GraphRiverBankVm } from "@/lib/core/gen/operations";
import { RIVER_DOMAIN, RIVER_IDS, riverFrame } from "../../../dev/river-fixture";
import {
  CENTRE,
  CHART,
  chartBudget,
  chartPlacement,
  countsLine,
  edgeAnchors,
  isTyping,
  journeyPlacement,
  journeyPlane,
  keyAction,
  LANDSCAPES,
  landscapeFor,
  levelTitle,
  pagerCopy,
  pageSizeFor,
  rowOf,
  shortDate,
  stoneDepth,
  stoneRect,
  ZOOM_STOPS,
} from "./layout";

const target = { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain };

function bank(over: Partial<GraphRiverBankVm>): GraphRiverBankVm {
  return {
    owner: "n",
    stones: ["a", "b", "c", "d"],
    total: 11,
    first: 0,
    hidden_nodes: 7,
    below_priority: 4,
    hidden_edges: 0,
    ...over,
  };
}

describe("landscapes and pages (E02-REQ-16, E02-REQ-47)", () => {
  it("shows the bend to depth 2, the bridge at 3 and the falls deeper", () => {
    expect([1, 2, 3, 4, 7].map(landscapeFor)).toEqual(["bend", "bend", "bridge", "falls", "falls"]);
    expect([1, 2, 3, 4].map(levelTitle)).toEqual([
      "Drive root",
      "River bend",
      "Red bridge",
      "Headwaters",
    ]);
  });

  it("pages as many children as the landscape's right bank has slots: 4, 5, 4", () => {
    expect([2, 3, 4].map(pageSizeFor)).toEqual([4, 5, 4]);
    expect(LANDSCAPES.bridge.right).toHaveLength(5);
    for (const landscape of Object.values(LANDSCAPES)) {
      expect(landscape.sources).toHaveLength(3);
    }
  });

  it("places the current stone in the river, the parent left and the page right", () => {
    const frame = riverFrame({ target, focus: RIVER_IDS.journal, page_size: 5 });
    const placed = journeyPlacement(frame, LANDSCAPES.bridge);
    expect(placed.map((p) => p.place)).toEqual([
      "river",
      "parent",
      "right",
      "right",
      "right",
      "right",
      "right",
    ]);
    expect(placed[0].slot.x).toBe(LANDSCAPES.bridge.river.x);
    expect(placed[1].stone.node.title).toBe("Notes");
    // A records stone in the river sits on the landscape's records cut-out.
    const year = riverFrame({ target, focus: RIVER_IDS.y2026 });
    expect(journeyPlacement(year, LANDSCAPES.falls)[0].slot.cutout).toBe(
      LANDSCAPES.falls.recordsCutout,
    );
  });
});

describe("the pager's copy (E02-REQ-14)", () => {
  it("reads '1–4 of 11 collections' / '7 hidden by priority' and turns only where it can", () => {
    const first = pagerCopy(bank({}));
    expect(first).toMatchObject({
      range: "1–4 of 11 collections",
      hidden: "7 hidden by priority",
      canPrevious: false,
      canNext: true,
      belowPriority: 4,
    });
    const last = pagerCopy(bank({ first: 4, stones: ["e", "f", "g"], hidden_nodes: 8 }));
    expect(last.range).toBe("5–7 of 11 collections");
    expect(last).toMatchObject({ canPrevious: true, canNext: false });
  });

  it("says 'All 5 collections' when one page holds them all", () => {
    const all = pagerCopy(
      bank({ stones: ["a", "b", "c", "d", "e"], total: 5, hidden_nodes: 0, below_priority: 0 }),
    );
    expect(all).toMatchObject({ range: "All 5 collections", hidden: null, canNext: false });
  });
});

describe("Chart (E02-REQ-17, E02-REQ-18, E02-REQ-19)", () => {
  it("budgets 9 stones with a panel open and 16 with both folded", () => {
    expect(chartBudget(true)).toBe(9);
    expect(chartBudget(false)).toBe(16);
    expect(CHART.grids.grid9).toHaveLength(8);
    expect(CHART.grids.grid16).toHaveLength(16);
  });

  it("keeps every stone's slot when a branch unfolds, and gives new stones free slots", () => {
    const grid = CHART.grids.grid16;
    const folded = riverFrame({ target, layout: "chart", budget: 16 });
    const before = chartPlacement(folded, grid);
    expect(before.get(folded.focus)).toBe(CENTRE);
    const unfolded = riverFrame({
      target,
      layout: "chart",
      budget: 16,
      unfold: [RIVER_IDS.notes, RIVER_IDS.agents],
    });
    expect(unfolded.stones.length).toBeLessThanOrEqual(16);
    const after = chartPlacement(unfolded, grid, before);
    for (const [id, slot] of after) {
      if (before.has(id)) expect(slot, id).toBe(before.get(id));
    }
    const slots = [...after.values()].filter((slot) => slot !== CENTRE);
    expect(new Set(slots).size).toBe(slots.length);
    // Notes' own children sit on Notes' side.
    const notesSide = grid[after.get(RIVER_IDS.notes) ?? 0].side;
    const journal = after.get(RIVER_IDS.journal);
    expect(journal).toBeDefined();
    expect(grid[journal ?? 0].side).toBe(notesSide);
  });

  it("sets a display mode and rows per stone for each zoom stop", () => {
    expect(ZOOM_STOPS.map((stop) => [stop.label, stop.mode, stop.rows])).toEqual([
      ["Drive", "title", 1],
      ["Groups", "names", 2],
      ["Items", "names", 3],
      ["Detail", "records", 4],
    ]);
  });
});

describe("a stone's depth and the selected row", () => {
  it("knows a path node's, a child's and an unfolded bank member's depth", () => {
    const chart = riverFrame({
      target,
      layout: "chart",
      budget: 16,
      unfold: [RIVER_IDS.notes],
    });
    expect(stoneDepth(chart, RIVER_IDS.root)).toBe(1);
    expect(stoneDepth(chart, RIVER_IDS.notes)).toBe(2);
    expect(stoneDepth(chart, RIVER_IDS.journal)).toBe(3);
    const notes = riverFrame({ target, focus: RIVER_IDS.notes, page_size: 4 });
    expect(stoneDepth(notes, RIVER_IDS.root)).toBe(1);
    expect(stoneDepth(notes, RIVER_IDS.journal)).toBe(3);
    // Unknown: a source's depth is the focus's until its frame says.
    expect(stoneDepth(notes, "elsewhere", true)).toBe(2);
    expect(stoneDepth(notes, "elsewhere")).toBe(3);
  });

  it("finds a row's node on any stone", () => {
    const year = riverFrame({ target, focus: RIVER_IDS.y2026, page_size: 4 });
    expect(rowOf(year, "f-2026-0")?.title).toBe("Harbor walk");
    expect(rowOf(year, "nowhere")).toBeUndefined();
  });
});

describe("copy and geometry", () => {
  it("writes a title stone's counts line, and an empty one", () => {
    const root = riverFrame({ target }).stones[0];
    expect(countsLine(root)).toBe("12 collections · 3 files");
    expect(countsLine({ ...root, collections: 0, entries: 0 })).toBe("Nothing here yet");
    expect(countsLine({ ...root, collections: 1, entries: 1 })).toBe("1 collection · 1 file");
  });

  it("shows dates as the rows do", () => {
    expect(shortDate("2026-12-18")).toBe("18 Dec");
    expect(shortDate(null)).toBeNull();
  });

  it("anchors an edge on the near sides of the two labels", () => {
    expect(edgeAnchors({ x: 100, y: 10 }, 40, { x: 300, y: 50 }, 20)).toEqual([
      { x: 120, y: 10 },
      { x: 290, y: 50 },
    ]);
    expect(edgeAnchors({ x: 300, y: 10 }, 40, { x: 100, y: 50 }, 20)).toEqual([
      { x: 280, y: 10 },
      { x: 110, y: 50 },
    ]);
  });
});

describe("the keyboard map (E02-REQ-20)", () => {
  const none = { ctrl: false, meta: false, alt: false };

  it("maps the arrows, Enter, Escape and U", () => {
    expect(keyAction("ArrowLeft", none, "journey")).toEqual({ type: "parent" });
    expect(keyAction("ArrowRight", none, "journey")).toEqual({ type: "first-child" });
    expect(keyAction("ArrowUp", none, "journey")).toEqual({ type: "move", delta: -1 });
    expect(keyAction("ArrowDown", none, "journey")).toEqual({ type: "move", delta: 1 });
    expect(keyAction("Enter", none, "journey")).toEqual({ type: "open" });
    expect(keyAction("Escape", none, "journey")).toEqual({ type: "deselect" });
    expect(keyAction("u", none, "chart")).toEqual({ type: "unfold" });
    expect(keyAction("u", none, "journey")).toBeNull();
  });

  it("leaves chords to the shell and ignores keys typed in a field", () => {
    expect(keyAction("ArrowLeft", { ...none, ctrl: true }, "journey")).toBeNull();
    const input = document.createElement("input");
    const button = document.createElement("button");
    expect(isTyping(input)).toBe(true);
    expect(isTyping(button)).toBe(false);
  });
});

describe("every stone inside the map while a panel is open (review finding 3)", () => {
  /** A cut-out's height over its width, from the derived art's manifest. */
  const aspects = new Map<string, number>();
  for (const file of ASSETS.files) {
    const name = file.file.split(".")[0];
    if (!aspects.has(name)) aspects.set(name, file.height / file.width);
  }
  const aspect = (cutout: string) => {
    const value = aspects.get(cutout);
    if (value === undefined) throw new Error(`no cut-out ${cutout}`);
    return value;
  };

  /**
   * The map between the panels as `river.css` lays it out: the app's sidebar (156 px), the
   * inspector (`min(330px, 34vw)`) and the search panel (`min(400px, 38vw)`) beside it; the
   * header (81 px with its search field wrapped) and the bottom bar (74 px) above and below.
   */
  function mapBetweenPanels(viewport: { width: number; height: number }) {
    const left = Math.min(330, viewport.width * 0.34);
    const right = Math.min(400, viewport.width * 0.38);
    return { width: viewport.width - 156 - left - right, height: viewport.height - 81 - 74 };
  }

  for (const viewport of [
    { width: 1280, height: 800 },
    { width: 1920, height: 1080 },
  ]) {
    it(`keeps every slot's stone inside the map at ${viewport.width}×${viewport.height}`, () => {
      const map = mapBetweenPanels(viewport);
      const plane = journeyPlane(map, "contain");
      expect(plane.left).toBeGreaterThanOrEqual(0);
      expect(plane.top).toBeGreaterThanOrEqual(0);
      for (const [id, landscape] of Object.entries(LANDSCAPES)) {
        const slots = [
          ...[landscape.river.cutout, landscape.rootCutout, landscape.recordsCutout].map(
            (cutout) => ({ name: `river ${cutout}`, slot: landscape.river, cutout }),
          ),
          { name: "parent", slot: landscape.parent, cutout: landscape.parent.cutout },
          ...landscape.right.map((slot, i) => ({ name: `right ${i}`, slot, cutout: slot.cutout })),
          ...landscape.sources.map((slot, i) => ({
            name: `source ${i}`,
            slot,
            cutout: slot.cutout,
          })),
        ];
        for (const { name, slot, cutout } of slots) {
          const stone = stoneRect(plane, slot, aspect(cutout));
          const where = `${id} ${name}`;
          expect(stone.left, where).toBeGreaterThanOrEqual(0);
          expect(stone.top, where).toBeGreaterThanOrEqual(0);
          expect(stone.left + stone.width, where).toBeLessThanOrEqual(map.width);
          expect(stone.top + stone.height, where).toBeLessThanOrEqual(map.height);
        }
      }
    });
  }

  it("crops with the cover plane the folded map keeps, which is why a panel switches it", () => {
    const map = mapBetweenPanels({ width: 1920, height: 1080 });
    const cover = journeyPlane(map, "cover");
    const parent = stoneRect(
      cover,
      LANDSCAPES.falls.parent,
      aspect(LANDSCAPES.falls.parent.cutout),
    );
    expect(parent.left).toBeLessThan(0);
  });
});
