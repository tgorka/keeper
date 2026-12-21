/**
 * The river map's pure layout (journey E02 S2): landscape by depth (E02-REQ-16), page size
 * (E02-REQ-47), the pager's copy (E02-REQ-14), Chart's slot keeping (E02-REQ-18) and zoom stops
 * (E02-REQ-19), and the keyboard map (E02-REQ-20).
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import ASSETS from "@/assets/graph-journey/assets.json";
import type { GraphRiverBankVm } from "@/lib/core/gen/operations";
import { RIVER_DOMAIN, RIVER_IDS, riverFrame } from "../../../dev/river-fixture";
import {
  bothPanelsFit,
  CENTRE,
  CHART,
  chartBudget,
  chartPlacement,
  countsLine,
  edgeAnchors,
  isTyping,
  journeyBounds,
  journeyPlacement,
  journeyPlane,
  keyAction,
  LABEL_MAX_HEIGHT,
  LABEL_MAX_WIDTH,
  LANDSCAPES,
  landscapeFor,
  levelTitle,
  MIN_MAP_WIDTH,
  PANELS,
  pagerCopy,
  pageSizeFor,
  panelWidths,
  pathTo,
  type Rect,
  rowOf,
  type Slot,
  shortDate,
  stoneDepth,
  stoneOfRow,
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
    // E02-REQ-32: Ctrl Enter (⌘ Enter) is the map's one chord, New window; Alt Enter is not.
    expect(keyAction("Enter", { ...none, ctrl: true }, "journey")).toEqual({ type: "new-window" });
    expect(keyAction("Enter", { ...none, meta: true }, "chart")).toEqual({ type: "new-window" });
    expect(keyAction("Enter", { ...none, alt: true }, "journey")).toBeNull();
    expect(keyAction("Enter", { ...none, ctrl: true, alt: true }, "journey")).toBeNull();
    const input = document.createElement("input");
    const button = document.createElement("button");
    expect(isTyping(input)).toBe(true);
    expect(isTyping(button)).toBe(false);
  });
});

describe("a row's stone and path (journey E02 S4)", () => {
  it("finds the stone a row is on and the path from the root to it", () => {
    const frame = riverFrame({ target, focus: RIVER_IDS.y2026, layout: "journey", page_size: 4 });
    expect(stoneOfRow(frame, "f-2026-0")?.node.id).toBe(RIVER_IDS.y2026);
    expect(stoneOfRow(frame, "nope")).toBeUndefined();
    expect(pathTo(frame, RIVER_IDS.y2026).map((n) => n.title)).toEqual([
      "tgdrive",
      "Notes",
      "Journal",
      "2026",
    ]);
    expect(pathTo(frame, RIVER_IDS.notes).map((n) => n.title)).toEqual(["tgdrive", "Notes"]);
    const notes = riverFrame({ target, focus: RIVER_IDS.notes, layout: "journey", page_size: 4 });
    expect(pathTo(notes, RIVER_IDS.journal).map((n) => n.title)).toEqual([
      "tgdrive",
      "Notes",
      "Journal",
    ]);
  });

  it("walks an unfolded Chart grandchild's owner chain: the focus, its child, the stone", () => {
    const chart = riverFrame({
      target,
      focus: RIVER_IDS.root,
      layout: "chart",
      budget: 16,
      unfold: [RIVER_IDS.notes],
    });
    expect(chart.stones.some((s) => s.node.id === RIVER_IDS.journal)).toBe(true);
    expect(pathTo(chart, RIVER_IDS.journal).map((n) => n.title)).toEqual([
      "tgdrive",
      "Notes",
      "Journal",
    ]);
    // A crumb jump to the stone is at its own depth.
    expect(pathTo(chart, RIVER_IDS.journal)).toHaveLength(stoneDepth(chart, RIVER_IDS.journal));
  });
});

describe("every stone and label inside the map, none overlapping (review)", () => {
  /** A cut-out's or floor strip's height over its width, from the derived art's manifest. */
  const aspects = new Map<string, number>();
  for (const file of ASSETS.files) {
    const name = file.file.split(".")[0];
    if (!aspects.has(name)) aspects.set(name, file.height / file.width);
  }
  const aspect = (name: string) => {
    const value = aspects.get(name);
    if (value === undefined) throw new Error(`no art ${name}`);
    return value;
  };

  /** The app's sidebar, the view's header (search field wrapped) and bottom bar, as styled. */
  const SIDEBAR = 156;
  const HEADER = 81;
  const BOTTOM = 74;

  /**
   * The map at `viewport` with the panels `open` asks for, under the view's rule: both stay only
   * while `bothPanelsFit`; else the one opened last (here the inspector) does, the other a rail.
   */
  function mapAt(viewport: { width: number; height: number }, open: "both" | "left" | "right") {
    const body = viewport.width - SIDEBAR;
    const { left, right } = panelWidths(viewport.width);
    const both = open === "both" && bothPanelsFit(body, viewport.width);
    const shown = open === "both" ? (both ? "both" : "left") : open;
    const width =
      body -
      (shown === "both" || shown === "left" ? left : PANELS.rail) -
      (shown === "both" || shown === "right" ? right : PANELS.rail);
    return { width, height: viewport.height - HEADER - BOTTOM, shown };
  }

  type Place = keyof typeof LABEL_MAX_HEIGHT;
  interface Box {
    left: number;
    top: number;
    right: number;
    bottom: number;
  }
  const box = (r: Rect): Box => ({
    left: r.left,
    top: r.top,
    right: r.left + r.width,
    bottom: r.top + r.height,
  });
  const inside = (b: Box, map: { width: number; height: number }) =>
    b.left >= 0 && b.top >= 0 && b.right <= map.width && b.bottom <= map.height;
  const overlap = (a: Box, b: Box) =>
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;

  it("fits the expanded surface and all incoming sources on folded, inspected and stacked maps", () => {
    const incoming = riverFrame({
      target,
      focus: RIVER_IDS.y2026,
      selected: RIVER_IDS.harborWalk,
      budget: 9,
    });
    for (const [landscape, focus] of [
      [LANDSCAPES.bend, RIVER_IDS.notes],
      [LANDSCAPES.bridge, RIVER_IDS.journal],
      [LANDSCAPES.falls, RIVER_IDS.y2026],
    ] as const) {
      const placed = journeyPlacement(
        riverFrame({ target, focus, page_size: landscape.right.length }),
        landscape,
      );
      const sources = journeyPlacement(incoming, landscape)
        .filter((p) => p.place === "source")
        .map((p, i) => ({
          ...p,
          stone: { ...p.stone, node: { ...p.stone.node, id: `source-${i}` } },
        }));
      expect(sources).toHaveLength(3);
      for (const width of [
        1672,
        1360,
        1360 - panelWidths(1360).left,
        1020,
        850,
        631,
        630,
        390,
        320,
      ]) {
        const height = width <= 630 ? 630 : 800;
        const normal = journeyBounds(placed, width, height, true).get(focus) as Rect;
        const mixed = placed.some((p) => p.place === "right");
        if (width <= 630) {
          expect(normal.width).toBeCloseTo(Math.min(width * 0.99, 475));
          expect(normal.height).toBe(height - 277);
          expect(normal.top + normal.height).toBe(height - 58);
        } else {
          expect(normal.width).toBeCloseTo(
            width * (width > 1020 ? (mixed ? 0.409 : 0.435) : mixed ? 0.48 : 0.512),
          );
          expect(normal.height).toBeCloseTo(
            Math.min(height * (landscape === LANDSCAPES.falls ? 0.668 : 0.7), width * 0.55),
          );
          expect(normal.left + normal.width / 2).toBeCloseTo(
            width * (width > 1020 ? landscape.river.x / 100 : mixed ? 0.493 : 0.523),
          );
        }
        for (const all of [placed, [...placed, ...sources]]) {
          const measured = journeyBounds(all, width, height, true);
          const face = box(measured.get(focus) as Rect);
          expect(measured.size).toBe(all.length);
          for (const [id, bounds] of measured) {
            const label = box(bounds);
            const where = `${landscape.art} at ${width}px, ${id}`;
            expect(inside(label, { width, height }), where).toBe(true);
            if (id !== focus) expect(overlap(face, label), where).toBe(false);
          }
        }
      }
    }
  });

  /**
   * Every drawn part of a stone in `slot`: its cut-out, its label at the most it may be (centred on
   * the slot, `LABEL_MAX_WIDTH` of the stone wide, `LABEL_MAX_HEIGHT` of the stage tall), and its
   * floor strip (115 % of the stone, its foot 35 % of its height below the stone's box).
   */
  function parts(plane: Rect, place: Place, slot: Slot, cutout: string) {
    const stone = stoneRect(plane, slot, aspect(cutout));
    const cx = stone.left + stone.width / 2;
    const cy = stone.top + stone.height / 2;
    const labelWidth = stone.width * LABEL_MAX_WIDTH;
    const labelHeight = (plane.width * LABEL_MAX_HEIGHT[place]) / 100;
    const label: Box = {
      left: cx - labelWidth / 2,
      right: cx + labelWidth / 2,
      top: cy - labelHeight / 2,
      bottom: cy + labelHeight / 2,
    };
    const boxBottom = cy + Math.max(stone.height, labelHeight) / 2;
    let floor: Box | null = null;
    if (slot.floor !== null) {
      const width = stone.width * 1.15;
      const height = width * aspect(slot.floor);
      floor = {
        left: cx - width / 2,
        right: cx + width / 2,
        top: boxBottom - height + 0.35 * height,
        bottom: boxBottom + 0.35 * height,
      };
    }
    return { stone: box(stone), label, floor };
  }

  const cases = [
    { viewport: { width: 1280, height: 800 }, open: "both" as const, shown: "left" },
    { viewport: { width: 1280, height: 800 }, open: "right" as const, shown: "right" },
    { viewport: { width: 1920, height: 1080 }, open: "both" as const, shown: "both" },
  ];
  for (const { viewport, open, shown } of cases) {
    it(`holds at ${viewport.width}×${viewport.height} with ${open} asked (${shown} shown)`, () => {
      const map = mapAt(viewport, open);
      expect(map.shown).toBe(shown);
      expect(map.width).toBeGreaterThanOrEqual(MIN_MAP_WIDTH);
      const plane = journeyPlane(map, "contain");
      for (const [id, landscape] of Object.entries(LANDSCAPES)) {
        const drawn: { name: string; label: Box }[] = [];
        const add = (name: string, place: Place, slot: Slot, cutouts: string[]) => {
          cutouts.forEach((cutout, index) => {
            const { stone, label, floor } = parts(plane, place, slot, cutout);
            const where = `${id} ${name} ${cutout}`;
            expect(inside(stone, map), `${where} stone`).toBe(true);
            expect(inside(label, map), `${where} label`).toBe(true);
            if (floor !== null) expect(inside(floor, map), `${where} floor`).toBe(true);
            if (index === 0) drawn.push({ name, label });
          });
        };
        add("river", "river", landscape.river, [
          landscape.river.cutout,
          landscape.rootCutout,
          landscape.recordsCutout,
        ]);
        add("parent", "parent", landscape.parent, [landscape.parent.cutout]);
        landscape.right.forEach((slot, i) => {
          add(`right ${i}`, "right", slot, [slot.cutout]);
        });
        landscape.sources.forEach((slot, i) => {
          add(`source ${i}`, "source", slot, [slot.cutout]);
        });
        // Every slot may be drawn at once (a page of children and three sources): no two meet.
        for (let a = 0; a < drawn.length; a += 1) {
          for (let b = a + 1; b < drawn.length; b += 1) {
            expect(
              overlap(drawn[a].label, drawn[b].label),
              `${id}: ${drawn[a].name} and ${drawn[b].name}`,
            ).toBe(false);
          }
        }
      }
    });
  }

  it("folds the older panel only below a usable map width", () => {
    expect(bothPanelsFit(1280 - SIDEBAR, 1280)).toBe(false);
    expect(bothPanelsFit(1920 - SIDEBAR, 1920)).toBe(true);
    // No layout yet (jsdom, a first render): nothing folds.
    expect(bothPanelsFit(0, 1280)).toBe(true);
  });

  it("crops with the cover plane the folded map keeps, which is why a panel switches it", () => {
    const map = mapAt({ width: 1920, height: 1080 }, "both");
    const cover = journeyPlane(map, "cover");
    const parent = stoneRect(
      cover,
      LANDSCAPES.falls.parent,
      aspect(LANDSCAPES.falls.parent.cutout),
    );
    expect(parent.left).toBeLessThan(0);
  });
});

describe("the label bounds river.css sets", () => {
  it("are the ones the geometry above proves", () => {
    const css = readFileSync(resolve(__dirname, "river.css"), "utf8");
    for (const [place, height] of Object.entries(LABEL_MAX_HEIGHT)) {
      const rule = new RegExp(
        `\\.journey-stone\\[data-place="${place}"\\] \\.journey-label \\{\\s*max-height: ${height}cqw;`,
      );
      expect(css, place).toMatch(rule);
    }
    expect(css).toMatch(/\.journey-label \{[^}]*max-width: 88%;/);
    expect(LABEL_MAX_WIDTH).toBe(0.88);
  });
});
