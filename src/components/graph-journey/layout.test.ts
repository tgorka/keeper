/**
 * The river map's pure layout (journey E02 S2): landscape by depth (E02-REQ-16), page size
 * (E02-REQ-47), the pager's copy (E02-REQ-14), and the keyboard map (E02-REQ-20).
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import ASSETS from "@/assets/graph-journey/assets.json";
import type { GraphRiverBankVm } from "@/lib/core/gen/operations";
import { RIVER_DOMAIN, RIVER_IDS, riverFrame } from "../../../dev/river-fixture";
import {
  aboveBar,
  BAR_FADE,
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
  overviewLines,
  pagerCopy,
  pageSizeFor,
  pathTo,
  type Rect,
  rowOf,
  type Slot,
  sentenceLines,
  shortDate,
  stoneDepth,
  stoneOfRow,
  stoneRect,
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
  it("reads '1–4 of 11 collections' / '4 hidden by priority' and turns only where it can", () => {
    const first = pagerCopy(bank({}));
    expect(first).toMatchObject({
      range: "1–4 of 11 collections",
      hidden: "4 hidden by priority",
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

describe("the lines a stone has for its sentence (D-72)", () => {
  const box = (width: number, height: number): Rect => ({ left: 0, top: 0, width, height });

  it("are two where the rock is high enough, one where it is low", () => {
    // The bank of a map of 1280, 1000 and 1920 pixels, the last a low one.
    expect(sentenceLines(box(218, 105), 17, 0)).toBe(2);
    expect(sentenceLines(box(184, 88), 17, 0)).toBe(2);
    expect(sentenceLines(box(300, 77), 17, 0)).toBe(1);
  });

  it("are fewer for an overview as the opened stone is lower, and none on the lowest", () => {
    expect([540, 360, 359, 299, 249].map(overviewLines)).toEqual([3, 3, 2, 1, 0]);
  });

  it("are fewer beside a row, and none where only the name has room", () => {
    expect(sentenceLines(box(184, 88), 17, 1)).toBe(1);
    expect(sentenceLines(box(300, 77), 17, 1)).toBe(0);
    expect(sentenceLines(box(180, 146), 17, 2)).toBe(2);
    expect(sentenceLines(box(180, 56), 17, 2)).toBe(0);
  });
});

describe("the keyboard map (E02-REQ-20)", () => {
  const none = { ctrl: false, meta: false, alt: false };

  it("maps the arrows, Enter and Escape", () => {
    expect(keyAction("ArrowLeft", none)).toEqual({ type: "parent" });
    expect(keyAction("ArrowRight", none)).toEqual({ type: "first-child" });
    expect(keyAction("ArrowUp", none)).toEqual({ type: "move", delta: -1 });
    expect(keyAction("ArrowDown", none)).toEqual({ type: "move", delta: 1 });
    expect(keyAction("Enter", none)).toEqual({ type: "open" });
    expect(keyAction("Escape", none)).toEqual({ type: "deselect" });
    expect(keyAction("u", none)).toBeNull();
  });

  it("leaves chords to the shell and ignores keys typed in a field", () => {
    expect(keyAction("ArrowLeft", { ...none, ctrl: true })).toBeNull();
    // E02-REQ-32: Ctrl Enter (⌘ Enter) is the map's one chord, New window; Alt Enter is not.
    expect(keyAction("Enter", { ...none, ctrl: true })).toEqual({ type: "new-window" });
    expect(keyAction("Enter", { ...none, meta: true })).toEqual({ type: "new-window" });
    expect(keyAction("Enter", { ...none, alt: true })).toBeNull();
    expect(keyAction("Enter", { ...none, ctrl: true, alt: true })).toBeNull();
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

  it("fits the expanded surface and all incoming sources on wide, narrow and stacked maps", () => {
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
      for (const width of [1672, 1360, 1030, 1020, 850, 631, 630, 390, 320]) {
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

  // The map is the whole view beside the app's sidebar: no bar above or below it.
  for (const map of [
    { width: 912, height: 652 },
    { width: 1232, height: 800 },
    { width: 1872, height: 1080 },
  ]) {
    it(`holds in a map of ${map.width}×${map.height}`, () => {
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

  it("draws the art past the map's edges, which is why the stones have bounds of their own", () => {
    const cover = journeyPlane({ width: 1000, height: 925 }, "cover");
    const parent = stoneRect(
      cover,
      LANDSCAPES.falls.parent,
      aspect(LANDSCAPES.falls.parent.cutout),
    );
    expect(parent.left).toBeLessThan(0);
  });
});

describe("the stone that answers over a phone's unfolded bar", () => {
  const face = (box: Rect) => box.top + box.height * 0.87;

  it("ends its face where the bar's veil begins, and has room for the first results", () => {
    for (const height of [490, 572, 632, 772, 872, 1100]) {
      for (const room of [152, 169, 200, 240]) {
        for (const full of [220, 353, 455]) {
          const box = { left: 62, top: height - 58 - full, width: 475, height: full };
          const over = aboveBar(box, height, room);
          const where = `${height}, ${room} for the bar, ${full} tall`;
          expect(over, where).toMatchObject({ left: 62, width: 475 });
          expect(face(over), where).toBeCloseTo(height - room - BAR_FADE);
          expect(over.top, where).toBeGreaterThanOrEqual(56 - 1e-6);
          expect(over.height, where).toBeLessThanOrEqual(full);
          // Under the bank where the map is tall enough, over it where it is not.
          if (height >= 772) expect(over.top, where).toBeGreaterThanOrEqual(219 - 1e-6);
          if (height >= 632) expect(over.height, where).toBeGreaterThanOrEqual(Math.min(full, 260));
        }
      }
    }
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

  it("omits the folder icon on a narrow right bank while keeping place links' own icons", () => {
    const css = readFileSync(resolve(__dirname, "river.css"), "utf8");
    const narrow = /@container \(max-width: 940px\) \{([\s\S]*?)\n\}/.exec(css)?.[1] ?? "";
    expect(narrow).toMatch(
      /\.journey-plane\s+\.journey-stone\[data-place="right"\]:not\(\.place-link\)\s+\.journey-kind\s*\{\s*display:\s*none;\s*\}/,
    );
  });
});
