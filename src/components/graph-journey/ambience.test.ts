/**
 * The river map's ambience, pure (journey E02 S5): the light order and its cookie (E02-REQ-36), the
 * Motion start rule (E02-REQ-41, E02-REQ-43), the hit-tests (E02-REQ-37, E02-REQ-38), the leaves'
 * bound (E02-REQ-39), the calico's poses (E02-REQ-40) and place — clear of every stone, floor strip
 * and label at both fits and two window sizes — the keyframes river.css adds animating only
 * `transform` and `opacity` (E02-REQ-39), and no rule of the map asking for the pointer inside a
 * `:has()`.
 */
import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import ASSETS from "@/assets/graph-journey/assets.json";
import {
  AMBIENCE_COOKIE,
  ambienceCookie,
  CALICO,
  calicoRect,
  insideWater,
  LEAF_STOPS,
  LIGHTS,
  lanternAt,
  leavesFor,
  MAX_LEAVES,
  motionAtStart,
  nextLight,
  nextPose,
  readAmbience,
  SCENES,
  type SceneId,
} from "./ambience.ts";
import {
  journeyPlane,
  keyAction,
  LABEL_MAX_HEIGHT,
  LABEL_MAX_WIDTH,
  LANDSCAPES,
  type Rect,
  type Slot,
  stoneRect,
} from "./layout";

const SCENE_IDS = Object.keys(SCENES) as SceneId[];

describe("light (E02-REQ-36)", () => {
  it("cycles Soft shade → Original → Dusk → Soft shade", () => {
    expect(LIGHTS[0]).toBe("soft-shade");
    expect([nextLight("soft-shade"), nextLight("original"), nextLight("dusk")]).toEqual([
      "original",
      "dusk",
      "soft-shade",
    ]);
  });

  it("answers L and M on the map, never with a modifier", () => {
    const none = { ctrl: false, meta: false, alt: false };
    expect(keyAction("l", none)).toEqual({ type: "light" });
    expect(keyAction("L", none)).toEqual({ type: "light" });
    expect(keyAction("m", none)).toEqual({ type: "motion" });
    expect(keyAction("m", { ...none, ctrl: true })).toBeNull();
  });
});

describe("the ambience cookie (E02-REQ-36, E02-REQ-43)", () => {
  it("keeps Light and Motion in one cookie, a year, and reads them back", () => {
    const assignment = ambienceCookie({ light: "dusk", motion: false });
    expect(assignment).toMatch(new RegExp(`^${AMBIENCE_COOKIE}=`));
    expect(assignment).toContain("max-age=31536000");
    const value = assignment.split(";")[0];
    expect(readAmbience(`other=1; ${value}; more=x`)).toEqual({ light: "dusk", motion: false });
  });

  it("writes no choice the person never made", () => {
    const value = ambienceCookie({ light: "original", motion: null }).split(";")[0];
    expect(readAmbience(value)).toEqual({ light: "original", motion: null });
  });

  it("is tolerant: absent, unknown, out of range or undecodable leaves the choice unmade", () => {
    const none = { light: null, motion: null };
    expect(readAmbience("")).toEqual(none);
    expect(readAmbience(`${AMBIENCE_COOKIE}=light%3Anoon%7Cmotion%3Amaybe`)).toEqual(none);
    expect(readAmbience(`${AMBIENCE_COOKIE}=%E0%A4%A`)).toEqual(none);
    expect(readAmbience(`${AMBIENCE_COOKIE}=garbage`)).toEqual(none);
    expect(readAmbience(`not_${AMBIENCE_COOKIE}=light%3Adusk`)).toEqual(none);
  });
});

describe("motion at start (E02-REQ-41, E02-REQ-43)", () => {
  it("is off under reduced motion whatever is stored, else the stored choice, on by default", () => {
    expect(motionAtStart(true, true)).toBe(false);
    expect(motionAtStart(true, null)).toBe(false);
    expect(motionAtStart(false, null)).toBe(true);
    expect(motionAtStart(false, false)).toBe(false);
    expect(motionAtStart(false, true)).toBe(true);
  });
});

describe("hit-tests (E02-REQ-37, E02-REQ-38)", () => {
  it("finds open water inside the polygon and land outside it", () => {
    const square: [number, number][] = [
      [10, 10],
      [20, 10],
      [20, 20],
      [10, 20],
    ];
    expect(insideWater({ x: 15, y: 15 }, square)).toBe(true);
    expect(insideWater({ x: 25, y: 15 }, square)).toBe(false);
    // Every landscape's river slot stands in its water; its parent slot on land.
    for (const id of SCENE_IDS) {
      const { river, parent } = LANDSCAPES[id];
      expect(insideWater(river, SCENES[id].water), `${id} river`).toBe(true);
      expect(insideWater(parent, SCENES[id].water), `${id} parent`).toBe(false);
      expect(SCENES[id].pools.length, `${id} pools`).toBeLessThanOrEqual(5);
      expect(SCENES[id].river.length, `${id} waypoints`).toBeGreaterThanOrEqual(5);
      expect(SCENES[id].river.length, `${id} waypoints`).toBeLessThanOrEqual(7);
    }
  });

  it("finds the nearest lantern within reach, and none far from every lantern", () => {
    const lanterns = SCENES.bend.lanterns;
    expect(lanternAt(lanterns[2], lanterns)).toBe(2);
    expect(lanternAt({ x: lanterns[0].x + 0.5, y: lanterns[0].y }, lanterns)).toBe(0);
    expect(lanternAt({ x: 90, y: 90 }, lanterns)).toBe(-1);
  });
});

describe("leaves (E02-REQ-39)", () => {
  it("drifts at most twelve leaves, each through five waypoints downstream, the same every time", () => {
    for (const id of SCENE_IDS) {
      const leaves = leavesFor(SCENES[id]);
      expect(leaves.length).toBeGreaterThan(0);
      expect(leaves.length).toBeLessThanOrEqual(MAX_LEAVES);
      expect(leavesFor(SCENES[id], 40)).toHaveLength(MAX_LEAVES);
      for (const leaf of leaves) {
        expect(leaf.points).toHaveLength(LEAF_STOPS);
        // Downstream is down the art: the last stop is below the first.
        expect(leaf.points[LEAF_STOPS - 1][1]).toBeGreaterThan(leaf.points[0][1]);
        expect(leaf.delay).toBeLessThanOrEqual(0);
        expect(leaf.duration).toBeGreaterThan(0);
      }
      expect(leavesFor(SCENES[id])).toEqual(leaves);
    }
  });
});

describe("the calico (E02-REQ-40)", () => {
  it("cycles back → look → loaf → back", () => {
    expect([nextPose(1), nextPose(2), nextPose(3)]).toEqual([2, 3, 1]);
  });

  it("is the box river.css draws", () => {
    const css = readFileSync(resolve(__dirname, "river.css"), "utf8");
    expect(css).toMatch(
      new RegExp(
        `\\.journey-calico \\{[^}]*width: ${CALICO.width}cqw;\\s*height: ${CALICO.height}cqw;`,
      ),
    );
  });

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
  const overlap = (a: Box, b: Box) =>
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;

  /** A stone's drawn parts, as layout.test.ts measures them: cut-out, capped label, floor strip. */
  function parts(plane: Rect, place: keyof typeof LABEL_MAX_HEIGHT, slot: Slot, cutout: string) {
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
    const out: [string, Box][] = [
      ["stone", box(stone)],
      ["label", label],
    ];
    if (slot.floor !== null) {
      const boxBottom = cy + Math.max(stone.height, labelHeight) / 2;
      const width = stone.width * 1.15;
      const height = width * aspect(slot.floor);
      out.push([
        "floor",
        {
          left: cx - width / 2,
          right: cx + width / 2,
          top: boxBottom - height + 0.35 * height,
          bottom: boxBottom + 0.35 * height,
        },
      ]);
    }
    return out;
  }

  for (const viewport of [
    { width: 1232, height: 800 },
    { width: 1872, height: 1080 },
  ]) {
    for (const fit of ["cover", "contain"] as const) {
      it(`sits clear of every stone, floor strip and label at ${viewport.width}×${viewport.height} (${fit})`, () => {
        // The map is the whole view beside the app's sidebar.
        const map = viewport;
        const plane = journeyPlane(map, fit);
        for (const id of SCENE_IDS) {
          const landscape = LANDSCAPES[id];
          const cat = box(calicoRect(plane, SCENES[id].calico));
          if (fit === "contain") {
            expect(cat.left >= 0 && cat.top >= 0, `${id} calico in the map`).toBe(true);
            expect(cat.right <= map.width && cat.bottom <= map.height).toBe(true);
          }
          const slots: [string, keyof typeof LABEL_MAX_HEIGHT, Slot, string[]][] = [
            [
              "river",
              "river",
              landscape.river,
              [landscape.river.cutout, landscape.rootCutout, landscape.recordsCutout],
            ],
            ["parent", "parent", landscape.parent, [landscape.parent.cutout]],
            ...landscape.right.map(
              (slot, i) =>
                [`right ${i}`, "right", slot, [slot.cutout]] as [string, "right", Slot, string[]],
            ),
            ...landscape.sources.map(
              (slot, i) =>
                [`source ${i}`, "source", slot, [slot.cutout]] as [
                  string,
                  "source",
                  Slot,
                  string[],
                ],
            ),
          ];
          for (const [name, place, slot, cutouts] of slots) {
            for (const cutout of cutouts) {
              for (const [part, b] of parts(plane, place, slot, cutout)) {
                expect(overlap(cat, b), `${id} calico over ${name} ${cutout} ${part}`).toBe(false);
              }
            }
          }
        }
      });
    }
  }
});

describe("the keyframes the map's CSS adds (E02-REQ-39)", () => {
  const river = readFileSync(resolve(__dirname, "river.css"), "utf8");
  const search = readFileSync(resolve(__dirname, "river-search.css"), "utf8");

  it.each([
    ["river.css", river, 6],
    ["river-search.css", search, 1],
  ])("animate only transform and opacity: %s", (_name, css, least) => {
    const keyframes = [...css.matchAll(/@keyframes\s+([\w-]+)\s*\{/g)];
    expect(keyframes.length).toBeGreaterThan(least);
    for (const match of keyframes) {
      // The block: from the opening brace to its matching close.
      let depth = 0;
      let end = (match.index ?? 0) + match[0].length - 1;
      for (; end < css.length; end += 1) {
        if (css[end] === "{") depth += 1;
        if (css[end] === "}") {
          depth -= 1;
          if (depth === 0) break;
        }
      }
      const block = css.slice((match.index ?? 0) + match[0].length, end);
      const properties = [...block.matchAll(/([\w-]+)\s*:/g)].map((m) => m[1]);
      expect(properties.length, match[1]).toBeGreaterThan(0);
      for (const property of properties) {
        expect(["transform", "opacity"], `${match[1]} animates ${property}`).toContain(property);
      }
    }
  });

  it("moves nothing of the search but by transform and opacity, and nothing with Motion off", () => {
    const lists = [...river.matchAll(/:is\(([^{]*?)\)\s*\{\s*transition: none;/g)].map((m) => m[1]);
    expect(lists).toHaveLength(2);
    let moving = 0;
    const rules = search.replace(/\/\*[\s\S]*?\*\//g, "").split("}");
    for (const rule of rules) {
      const [selector, block = ""] = rule.split("{").slice(-2);
      const moves = /\s(animation|transition):\s*([^;]+);/.exec(block);
      if (moves === null) continue;
      moving += 1;
      if (moves[1] === "transition") expect(moves[2], selector).toMatch(/^(opacity|transform) /);
      // Each class that moves is in both lists: a view that says "reduce", and one that has not said.
      for (const part of selector.split(",")) {
        const name = part.trim().split(" ").pop() ?? "";
        for (const list of lists) expect(list.split(/[\s,]+/), part.trim()).toContain(name);
      }
    }
    expect(moving).toBeGreaterThan(3);
  });

  it("defines the ambience tokens in both theme blocks", () => {
    const css = readFileSync(resolve(__dirname, "../../index.css"), "utf8");
    for (const token of ["--river-shade", "--river-dusk", "--river-leaf", "--river-ripple"]) {
      expect(css.split(`${token}:`).length - 1, token).toBe(2);
    }
  });
});

describe("what lights under the pointer", () => {
  // WebKit applies `:has(:hover)` when the pointer comes and leaves it applied when it has gone: a
  // flag or a stone stayed lit until something else repainted it.
  it.each(
    readdirSync(__dirname, { recursive: true, encoding: "utf8" }).filter((file) =>
      file.endsWith(".css"),
    ),
  )("is never asked through :has() in %s", (file) => {
    const css = readFileSync(resolve(__dirname, file), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    const asked = css.split(":has(").slice(1);
    for (const rest of asked) {
      // What stands in this `:has()`: up to the parenthesis that closes it.
      let depth = 1;
      let end = 0;
      for (; end < rest.length && depth > 0; end += 1) {
        if (rest[end] === "(") depth += 1;
        if (rest[end] === ")") depth -= 1;
      }
      expect(rest.slice(0, end - 1)).not.toContain(":hover");
    }
  });
});
