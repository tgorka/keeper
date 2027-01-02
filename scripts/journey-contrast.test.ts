/**
 * The contrast sampler (journey E02 S5; E02-REQ-45, OKR-7): every stone slot of the bend, the
 * bridge and the falls — river (on each cut-out it may take), parent, right bank and sources —
 * under Soft shade, Original and Dusk, with the scrim the slot
 * names: the label's cream ink is 4.5:1 or more over the brightest composited pixel under the
 * label's largest box, every lantern lit. So are the words that float over the map's top edge, those
 * of the unfolded search over its veil, a result's on the search stone, and a pinned place's name and
 * reading beside its flag (epic-journey-places DESIGN.md). A slot that fails takes `scrim-strong` in
 * `slots.json`.
 *
 * Measured on the COMMITTED derived art (`src/assets/graph-journey/<name>.<w>.png`), the frame the
 * map draws (the stones' plane covers the art one to one).
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { SCENES, type Scene } from "../src/components/graph-journey/ambience.ts";
import {
  BAR_FADE,
  LABEL_MAX_HEIGHT,
  LABEL_MAX_WIDTH,
  LANDSCAPES,
  type LandscapeId,
  type Slot,
  STAGE,
} from "../src/components/graph-journey/layout";
import { GROUND, LOW_ROCK } from "../src/components/graph-journey/places/flags";
import {
  type FlagBox,
  overInspector,
  placesLayout,
} from "../src/components/graph-journey/places/slots";
import { ASSET_DIR } from "./lib/journey-art";
import {
  type Box,
  contrast,
  type Glow,
  insidePolygon,
  type LightLayer,
  over,
  type Rgba,
  readToken,
  sampleLabel,
} from "./lib/journey-contrast";
import { type Png, readPng } from "./lib/png-alpha";

const ROOT = resolve(__dirname, "..");
const CSS = readFileSync(join(ROOT, "src/index.css"), "utf8");
const INK = readToken(CSS, "river-edge-contains").rgb;
const SCRIMS: Record<Slot["scrim"], Rgba> = {
  scrim: readToken(CSS, "river-scrim"),
  "scrim-strong": readToken(CSS, "river-scrim-strong"),
};
const FLOOR = 4.5;

/** The derived PNG of art `name` (the landscapes' 1672, a cut-out's natural size). */
const PNGS = new Map<string, Png>();
function art(name: string): Png {
  const known = PNGS.get(name);
  if (known !== undefined) return known;
  const dir = join(ROOT, ASSET_DIR);
  const files = readdirSync(dir)
    .filter((file) => file.startsWith(`${name}.`) && file.endsWith(".png"))
    .sort((a, b) => Number(b.split(".")[1]) - Number(a.split(".")[1]));
  if (files.length === 0) throw new Error(`no PNG for ${name}`);
  const png = readPng(join(dir, files[0]));
  PNGS.set(name, png);
  return png;
}

/** Stage percent → art pixels. */
const px = (x: number) => (x * STAGE.width) / 100;
const py = (y: number) => (y * STAGE.height) / 100;

/** The three lights over `scene`: Soft shade spares its open water and lit windows. */
function lights(scene: Scene): [string, LightLayer | null][] {
  const water = scene.water.map(([x, y]) => [px(x), py(y)]);
  const windows = scene.lanterns.map((l) => ({ x: px(l.x), y: py(l.y), r: px(l.r) }));
  return [
    [
      "soft-shade",
      {
        colour: readToken(CSS, "river-shade"),
        spares: (x, y) =>
          insidePolygon(x, y, water) || windows.some((w) => Math.hypot(w.x - x, w.y - y) <= w.r),
      },
    ],
    ["original", null],
    ["dusk", { colour: readToken(CSS, "river-dusk") }],
  ];
}

/** The lit scale of a lantern's glow (river.css `.journey-lantern[data-lit]`). */
const LIT_SCALE = 1.45;
const LANTERN = readToken(CSS, "river-lantern").rgb;

/** Every lantern of `scene` lit: its glow's radius is `r` (half its width) at the lit scale. */
const glowsOf = (scene: Scene): Glow[] =>
  scene.lanterns.map((l) => ({
    x: px(l.x),
    y: py(l.y),
    radius: px(l.r) * LIT_SCALE,
    colour: LANTERN,
  }));

/** A box `width`×`height` art pixels centred on stage-percent (x, y). */
const centred = (x: number, y: number, width: number, height: number): Box => ({
  left: px(x) - width / 2,
  top: py(y) - height / 2,
  width,
  height,
});

interface Case {
  where: string;
  slot: Slot;
  place: keyof typeof LABEL_MAX_HEIGHT;
  cutouts: string[];
}

function cases(id: LandscapeId): Case[] {
  const landscape = LANDSCAPES[id];
  return [
    {
      where: "river",
      slot: landscape.river,
      place: "river",
      cutouts: [landscape.river.cutout, landscape.rootCutout, landscape.recordsCutout],
    },
    {
      where: "parent",
      slot: landscape.parent,
      place: "parent",
      cutouts: [landscape.parent.cutout],
    },
    ...landscape.right.map((slot, i) => ({
      where: `right ${i}`,
      slot,
      place: "right" as const,
      cutouts: [slot.cutout],
    })),
    ...landscape.sources.map((slot, i) => ({
      where: `source ${i}`,
      slot,
      place: "source" as const,
      cutouts: [slot.cutout],
    })),
  ];
}

describe("the sampler's arithmetic", () => {
  it("reads the tokens it composites with", () => {
    expect(SCRIMS.scrim.alpha).toBe(0.62);
    expect(SCRIMS["scrim-strong"].alpha).toBe(0.78);
    expect(INK).toEqual([0xef, 0xe8, 0xd2]);
  });

  it("finds a weak scrim over white failing and the strong one passing", () => {
    const white: [number, number, number] = [255, 255, 255];
    expect(contrast(INK, over(white, SCRIMS.scrim))).toBeLessThan(FLOOR);
    expect(contrast(INK, over(white, SCRIMS["scrim-strong"]))).toBeGreaterThanOrEqual(FLOOR);
  });
});

describe("the lanterns' glow", () => {
  it("lights the labels it reaches: bend source 0 is brighter under its lit lanterns", () => {
    const slot = LANDSCAPES.bend.sources[0];
    const width = px(slot.scale);
    const label = centred(slot.x, slot.y, width * LABEL_MAX_WIDTH, px(LABEL_MAX_HEIGHT.source));
    const measure = (glows: Glow[]) =>
      sampleLabel(
        { landscape: art("bend"), light: null, glows, scrim: SCRIMS[slot.scrim], label },
        INK,
      ).ratio;
    const dark = measure([]);
    const lit = measure(glowsOf(SCENES.bend));
    expect(lit).toBeLessThan(dark);
  });
});

describe("label contrast over the art (E02-REQ-45)", () => {
  for (const id of Object.keys(LANDSCAPES) as LandscapeId[]) {
    it(`keeps the expanded ${id} file face, hover, selection and match legible in every light`, () => {
      const landscape = LANDSCAPES[id];
      const { x, y } = landscape.river;
      const pill = readToken(CSS, "river-pill");
      const secondary = over(readToken(CSS, "river-jade").rgb, { rgb: INK, alpha: 0.82 });
      const matchInk = over(INK, { rgb: LANTERN, alpha: 0.55 });
      // CSS color-mix premultiplies the translucent pill before interpolating.
      const alpha = 0.28 + 0.72 * pill.alpha;
      const match = { rgb: over(pill.rgb, { rgb: LANTERN, alpha: 0.28 / alpha }), alpha };
      for (const [light, layer] of lights(SCENES[id])) {
        // Mixed, files only, and both narrower face insets, measured on each landscape.
        for (const [width, left, top, innerWidth, innerHeight] of [
          [STAGE.width * 0.409, 0.14, 0.15, 0.765, 0.72],
          [STAGE.width * 0.435, 0.14, 0.15, 0.765, 0.72],
          [406, 0.12, 0.145, 0.8, 0.73],
          [310, 0.1, 0.145, 0.83, 0.73],
        ]) {
          const box = centred(
            x,
            y,
            width,
            Math.min(width <= 406 ? 455 : Infinity, STAGE.height * (id === "falls" ? 0.668 : 0.7)),
          );
          const { brightest } = sampleLabel(
            {
              landscape: art(landscape.art),
              light: layer,
              glows: glowsOf(SCENES[id]),
              cutout: { png: art(landscape.recordsCutout), box },
              scrim: SCRIMS["scrim-strong"],
              label: {
                left: box.left + box.width * left,
                top: box.top + box.height * top,
                width: box.width * innerWidth,
                height: box.height * innerHeight,
              },
            },
            INK,
          );
          // Omit the additional dark gradient, measuring the lighter bound under the ink.
          const selected = over(over(brightest, { ...pill, alpha: 0.45 * pill.alpha }), {
            rgb: LANTERN,
            alpha: 0.14,
          });
          const hover = over(brightest, { rgb: INK, alpha: 0.0392 });
          for (const background of [brightest, hover, selected]) {
            for (const ink of [INK, secondary, LANTERN]) {
              expect(contrast(ink, background), light).toBeGreaterThanOrEqual(FLOOR);
            }
            expect(contrast(matchInk, over(background, match)), light).toBeGreaterThanOrEqual(
              FLOOR,
            );
          }
        }
      }
    });

    it(`keeps every label of the ${id} at ${FLOOR}:1 in every light`, () => {
      const landscape = art(LANDSCAPES[id].art);
      const failures: string[] = [];
      for (const { where, slot, place, cutouts } of cases(id)) {
        const stoneWidth = px(slot.scale);
        const label = centred(
          slot.x,
          slot.y,
          stoneWidth * LABEL_MAX_WIDTH,
          px(LABEL_MAX_HEIGHT[place]),
        );
        for (const [light, layer] of lights(SCENES[id])) {
          for (const cutout of cutouts) {
            const png = art(cutout);
            const height = (stoneWidth * png.height) / png.width;
            const { ratio } = sampleLabel(
              {
                landscape,
                light: layer,
                glows: glowsOf(SCENES[id]),
                cutout: { png, box: centred(slot.x, slot.y, stoneWidth, height) },
                scrim: SCRIMS[slot.scrim],
                label,
              },
              INK,
            );
            if (ratio < FLOOR) {
              failures.push(
                `${id} ${where} (${cutout}, ${slot.scrim}) ${light}: ${ratio.toFixed(2)}:1`,
              );
            }
          }
        }
      }
      expect(failures).toEqual([]);
    });
  }

  it(`keeps the breadcrumb, Places, the search field and Options at ${FLOOR}:1 over any sky`, () => {
    const controls = readFileSync(
      join(ROOT, "src/components/graph-journey/river-controls.css"),
      "utf8",
    );
    // The share of the pill's colour behind each, the lighter the less.
    const share = (rule: string) => {
      const at = controls.indexOf(rule);
      const found = /var\(--river-pill\) (\d+)%, transparent/.exec(controls.slice(at));
      if (at < 0 || found === null) throw new Error(`no background under ${rule}`);
      return Number(found[1]) / 100;
    };
    const pill = readToken(CSS, "river-pill");
    const failures: string[] = [];
    for (const [what, rule] of [
      ["the search field", ".journey-topline .journey-search {"],
      [
        "the breadcrumb, Places and Options",
        ".journey-topline :is(.journey-breadcrumb, .journey-places, .journey-map-options) {",
      ],
    ]) {
      const scrim = { ...pill, alpha: pill.alpha * share(rule) };
      for (const id of Object.keys(LANDSCAPES) as LandscapeId[]) {
        for (const [light, layer] of lights(SCENES[id])) {
          // A wide view crops the sky, so any of the art's upper third may lie behind them.
          const label = { left: 0, top: 0, width: STAGE.width, height: py(34) };
          const landscape = art(LANDSCAPES[id].art);
          const { ratio } = sampleLabel({ landscape, light: layer, scrim, label }, INK);
          if (ratio < FLOOR) failures.push(`${what}, ${id} ${light}: ${ratio.toFixed(2)}:1`);
        }
      }
    }
    expect(failures).toEqual([]);
  });

  it(`gives the bar's dictation the river's ground and ink, at ${FLOOR}:1 over any sky`, () => {
    const css = readFileSync(join(ROOT, "src/components/graph-journey/river-search.css"), "utf8");
    const block = /\.journey-dictation \{([^}]*)\}/.exec(css)?.[1] ?? "";
    // keeper's own light theme would put its paper under the river's cream ink (1.09:1).
    expect(block).toContain("--background: var(--river-pill);");
    for (const ink of ["foreground", "muted-foreground", "secondary-foreground"]) {
      expect(block).toContain(`--${ink}: var(--journey-ink);`);
    }
    const ground = over([255, 255, 255], readToken(CSS, "river-pill"));
    expect(contrast(INK, ground)).toBeGreaterThanOrEqual(FLOOR);
  });

  it(`keeps a result's marked words and why it matched at ${FLOOR}:1 on the search stone`, () => {
    const css = readFileSync(join(ROOT, SEARCH_CSS), "utf8");
    // CSS color-mix premultiplies the translucent pill before interpolating.
    const pill = readToken(CSS, "river-pill");
    const part = share(css, ".journey-found mark {", "river-lantern");
    const alpha = part + (1 - part) * pill.alpha;
    const mark = { rgb: over(pill.rgb, { rgb: LANTERN, alpha: part / alpha }), alpha };
    const jade = readToken(CSS, "river-jade").rgb;
    const passage = over(jade, { rgb: INK, alpha: 0.9 });
    for (const id of Object.keys(LANDSCAPES) as LandscapeId[]) {
      const landscape = LANDSCAPES[id];
      const { x, y } = landscape.river;
      for (const [light, layer] of lights(SCENES[id])) {
        const box = centred(
          x,
          y,
          STAGE.width * 0.409,
          STAGE.height * (id === "falls" ? 0.668 : 0.7),
        );
        const { brightest } = sampleLabel(
          {
            landscape: art(landscape.art),
            light: layer,
            glows: glowsOf(SCENES[id]),
            cutout: { png: art(landscape.recordsCutout), box },
            scrim: SCRIMS["scrim-strong"],
            label: {
              left: box.left + box.width * 0.14,
              top: box.top + box.height * 0.15,
              width: box.width * 0.765,
              height: box.height * 0.72,
            },
          },
          INK,
        );
        const picked = over(brightest, readToken(CSS, "river-row-selected"));
        // The row under the cursor: the lantern's light at its left edge, under the first word.
        const lit = over(brightest, { rgb: LANTERN, alpha: 0.2 });
        for (const ground of [brightest, picked, lit]) {
          expect(contrast(passage, ground), light).toBeGreaterThanOrEqual(FLOOR);
          expect(contrast(LANTERN, brightest), light).toBeGreaterThanOrEqual(FLOOR);
          expect(contrast(INK, over(ground, mark)), light).toBeGreaterThanOrEqual(FLOOR);
        }
      }
    }
  });
});

const SEARCH_CSS = "src/components/graph-journey/river-search.css";

/** The share of `token`'s colour in the first `color-mix` after `rule`. */
function share(css: string, rule: string, token: string): number {
  const at = css.indexOf(rule);
  const found = new RegExp(`var\\(--${token}\\) (\\d+)%`).exec(css.slice(at));
  if (at < 0 || found === null) throw new Error(`no ${token} under ${rule}`);
  return Number(found[1]) / 100;
}

describe("the unfolded search over its veil (epic-journey-search, OKR-7)", () => {
  const css = readFileSync(join(ROOT, SEARCH_CSS), "utf8");
  const pill = readToken(CSS, "river-pill");
  const jade = readToken(CSS, "river-jade").rgb;
  const soft = over(jade, { rgb: INK, alpha: 0.84 });
  /** Sunk stones show through at this much; their words are the brightest thing under the veil. */
  const SUNK = 0.3;

  interface Veil {
    /** Its half width, as a share of the bar's width. */
    half: number;
    height(bar: number): number;
    stops: [at: number, share: number][];
    /** Laid so many times. */
    times: number;
    /** It hangs from the bar at the map's foot. */
    low: boolean;
    /** How much of the stones' own words shows under it: sunk, or an answer's whole. */
    through: number;
  }
  const first = css.indexOf("\n.journey-search-veil {");
  if (first < 0) throw new Error("no .journey-search-veil rule");
  const baseRule = css.slice(first, css.indexOf("}", first));
  const baseW = Number(/(?<![-\w])width:\s*(\d+)px;/.exec(baseRule)?.[1]);
  const baseH = Number(/(?<![-\w])height:\s*(\d+)px;/.exec(baseRule)?.[1]);
  const baseMargin = Number(/(?<![-\w])margin-left:\s*-(\d+)px;/.exec(baseRule)?.[1]);
  if (
    !Number.isFinite(baseW) ||
    baseW <= 0 ||
    !Number.isFinite(baseH) ||
    baseH <= 0 ||
    !Number.isFinite(baseMargin)
  ) {
    throw new Error("no base box size of the veil");
  }
  const scale =
    /transform:\s*scale\(\s*calc\(var\(--bar-w, \d+\) \* ([\d.]+) \/ (\d+)\),\s*calc\(\(var\(--bar-h, 0\) \* ([\d.]+) \+ var\(--veil-pad, (\d+)\)\) \/ (\d+)\)\s*\);/.exec(
      baseRule,
    );
  if (scale === null) throw new Error("no scale of the veil");
  const [, widthMul, widthDiv, heightMul, heightPad, heightDiv] = scale.map(Number);
  if (widthDiv <= 0 || heightDiv <= 0) throw new Error("invalid scale divisor of the veil");
  const effectiveWidthFactor = (baseW * widthMul) / widthDiv;
  const effectiveHeight = (bar: number) => (baseH * (bar * heightMul + heightPad)) / heightDiv;

  /** The veil as river-search.css draws it: `from` is where its rule begins. */
  const veilOf = (from: number, low: boolean): Veil => {
    if (from < 0) throw new Error("no veil rule");
    const rule = css.slice(from, css.indexOf("}", from));
    const ellipse = /radial-gradient\(\s*(\d+)% 100% at 50% (0|100%)/.exec(rule);
    if (ellipse === null || ellipse[2] !== (low ? "100%" : "0")) {
      throw new Error("no radial-gradient of the veil");
    }
    const stops = [
      ...rule.matchAll(/var\(--river-pill\) (\d+)%, transparent\) (?:0 )?(\d+)%/g),
    ].map(([, part, at]): [number, number] => [Number(at) / 100, Number(part) / 100]);
    expect(stops).toHaveLength(3);
    return {
      half: (effectiveWidthFactor * Number(ellipse[1])) / 100,
      height: effectiveHeight,
      stops: [[0, stops[0][1]], ...stops, [1, 0]],
      times: 1,
      low,
      through: SUNK,
    };
  };
  const wide = veilOf(first, false);
  // The phone's is 62 % of the same width, and laid twice over an answer.
  const phoneStart = css.indexOf("\n  .journey-search-veil {", first + 1);
  if (phoneStart < 0) throw new Error("no phone .journey-search-veil rule");
  const phoneRule = css.slice(phoneStart, css.indexOf("}", phoneStart));
  const phone = veilOf(phoneStart, true);
  expect(css).toMatch(
    /\[data-over\] \.journey-search-veil \{\s*background: var\(--veil\), var\(--veil\);/,
  );
  // Over what words find it is the bar's own ground, as dark at every word of it, and what is read
  // on the stone ends where it begins. A query's panel stands over its answer still.
  const own = css.indexOf('.journey-search[data-over]:not([data-how="cypher"])');
  if (own < 0) throw new Error("no phone answer veil rule");
  const ground = css.slice(own, css.indexOf("\n  }", own));
  const [, dense, fade] =
    /var\(--river-pill\) (\d+)%, transparent\) 0 calc\(100% - (\d+)px\)/.exec(ground) ?? [];
  const groundHeight = /height: calc\(var\(--bar-h, 0\) \* ([\d.]+)px \+ (\d+)px\);/.exec(ground);
  if (groundHeight === null) throw new Error("no height of the phone answer veil");
  const [, groundBarScale, spare] = groundHeight;
  const answering: Veil = {
    ...phone,
    times: 2,
    through: 1,
    height: (bar) => bar * Number(groundBarScale) + Number(spare),
    stops: [[1, Number(dense) / 100]],
  };
  const query: Veil = { ...phone, times: 2, through: 1 };
  it("scales its fixed base box to the exact bar-relative veil geometry", () => {
    expect(baseRule).toContain("left: 50%;");
    expect(baseMargin).toBe(baseW / 2);
    expect(baseRule).toContain("top: -14px;");
    expect(baseRule).toContain("transform-origin: 50% 0;");
    expect(effectiveWidthFactor).toBeCloseTo(widthMul, 10);
    expect(effectiveHeight(0)).toBeCloseTo(heightPad, 10);
    expect(effectiveHeight(100)).toBeCloseTo(100 * heightMul + heightPad, 10);
    expect(phoneRule).toContain("bottom: -14px;");
    expect(phoneRule).toContain("transform-origin: 50% 100%;");
    expect(phoneRule).not.toMatch(/(?<![-\w])(?:width|height|margin-left|transform):/);
  });
  it("ends where the stone's own words do, on a phone", () => {
    expect(ground).toContain("transform: none;");
    const groundWidth = /width: calc\(var\(--bar-w, 0\) \* ([\d.]+)px\);/.exec(ground);
    const groundMargin = /margin-left: calc\(var\(--bar-w, 0\) \* -([\d.]+)px\);/.exec(ground);
    expect(Number(groundWidth?.[1])).toBeCloseTo(effectiveWidthFactor, 10);
    expect(Number(groundMargin?.[1])).toBeCloseTo(effectiveWidthFactor / 2, 10);
    expect(Number(groundBarScale)).toBe(1);
    expect(Number(fade)).toBe(BAR_FADE);
    // It hangs 14px under the bar.
    expect(Number(spare)).toBe(14 + BAR_FADE);
  });

  const alphaAt = ({ stops, times }: Veil, t: number): number => {
    const next = stops.findIndex(([at]) => at >= t);
    if (next < 0) return 0;
    const [b, y] = stops[next];
    const [a, x] = stops[Math.max(0, next - 1)];
    const part = b === a ? y : x + ((y - x) * (t - a)) / (b - a);
    return 1 - (1 - pill.alpha * part) ** times;
  };

  // The map's size, the bar's width, and how tall what is unfolded is: before a word is typed, and
  // with words. A query's panel is taller, and the veil with it.
  for (const [what, map, bar, heights, veil] of [
    ["1780×1250", [1624, 1250], 760, [349, 159], wide],
    ["1280×800", [1124, 800], 662, [349, 159], wide],
    ["900×800", [900, 800], 867, [349, 159], wide],
    ["600×900", [600, 900], 580, [450], phone],
    ["600×900 over an answer", [600, 900], 580, [152], answering],
    ["600×900, a query over its answer", [600, 900], 580, [152], query],
    ["390×800", [390, 800], 370, [560], phone],
    ["390×800 over an answer", [390, 800], 370, [214], answering],
    ["390×800, a query over its answer", [390, 800], 370, [214], query],
  ] as [string, [number, number], number, number[], Veil][]) {
    it(`keeps every word at ${FLOOR}:1 at ${what}`, () => {
      const [width, height] = map;
      const scale = Math.max(width / STAGE.width, height / STAGE.height);
      const left = (width - STAGE.width * scale) / 2;
      const top = height - STAGE.height * scale;
      const failures: string[] = [];
      for (const id of Object.keys(LANDSCAPES) as LandscapeId[]) {
        const landscape = art(LANDSCAPES[id].art);
        for (const [light, layer] of lights(SCENES[id])) {
          for (const tall of heights) {
            const veilHeight = veil.height(tall);
            const edge = veil.low ? 10 : 14;
            // Every word stands between the bar's own insets, in cells as small as a word.
            for (let y = 0; y < tall; y += 20) {
              for (let x = 16; x < bar - 16; x += 40) {
                const far = Math.hypot(
                  Math.max(Math.abs(x - bar / 2), Math.abs(x + 40 - bar / 2)) / (bar * veil.half),
                  (y + 20 + 14) / veilHeight,
                );
                const from = veil.low ? height - edge - y - 20 : edge + y;
                const cell = {
                  left: ((width - bar) / 2 + x - left) / scale,
                  top: (from - top) / scale,
                  width: 40 / scale,
                  height: 20 / scale,
                };
                const { brightest } = sampleLabel(
                  {
                    landscape,
                    light: layer,
                    glows: glowsOf(SCENES[id]),
                    scrim: { rgb: pill.rgb, alpha: 0 },
                    label: cell,
                  },
                  INK,
                );
                // A word under it fills no more than half of the cell it shows through in.
                const under = over(brightest, { rgb: INK, alpha: veil.through / 2 });
                const ground = over(under, { rgb: pill.rgb, alpha: alphaAt(veil, far) });
                const ratio = contrast(soft, ground);
                if (ratio < FLOOR)
                  failures.push(`${id} ${light} ${tall} (${x}, ${y}): ${ratio.toFixed(2)}:1`);
              }
            }
          }
        }
      }
      expect(failures.slice(0, 5)).toEqual([]);
    });
  }
});

describe("the pinned places' flags (epic-journey-places, OKR-7)", () => {
  const places = readFileSync(join(ROOT, "src/components/graph-journey/places/places.css"), "utf8");
  const LIVE = readToken(CSS, "place-live").rgb;
  const WARN = readToken(CSS, "place-warn").rgb;

  /** The rule under `selector`, which the geometry below is read from. */
  const rule = (selector: string) => {
    const at = places.indexOf(`\n${selector} {`);
    if (at < 0) throw new Error(`no rule ${selector}`);
    return places.slice(at, places.indexOf("}", at));
  };
  const number = (selector: string, pattern: RegExp) => {
    const found = pattern.exec(rule(selector));
    if (found === null) throw new Error(`${selector} has no ${pattern}`);
    return Number(found[1]);
  };

  /** A flag's parts in the map's pixels: its rock, what grows at its foot, and its words' box. */
  function parts(slot: number, { form, left, top, width, height }: FlagBox) {
    const bottom = top + height;
    const standing = (share: number, wide: number, from: number): Box => ({
      left: from,
      top: bottom - height * share,
      width: wide,
      height: height * share,
    });
    const growth = number(".place-floor", /height: (\d+)%/) / 100;
    if (form !== "full") {
      const low = '.place-flag[data-form="compact"]';
      const wide = Math.min(width, height * 3.2);
      const indent =
        height * number(`${low} .place-words`, /left: calc\(var\(--flag-h\) \* ([\d.]+)/);
      const foot = bottom - number(`${low} .place-words`, /bottom: (\d+)px/);
      const lines = height >= 48 ? 14 * 1.25 + 22 : 22;
      return {
        rock: standing(number(`${low} .place-rock`, /height: (\d+)%/) / 100, wide, left - 2),
        floor: standing(growth, wide, left - 2),
        words: { left: left + indent, top: foot - lines, width: width - indent, height: lines },
      };
    }
    const staff = number(
      slot === 4 ? '.place-flag[data-slot="4"]' : ".place-flag",
      /--staff: ([\d.]+)%/,
    );
    const indent =
      (width * staff) / 100 + height * number(".place-words", /--flag-h\) \* ([\d.]+)\)/);
    const foot = bottom - (height * number(".place-words", /bottom: (\d+)%/)) / 100;
    const lines = 21 * 1.25 + 28;
    return {
      rock: standing(number(".place-rock,\n.place-floor", /height: (\d+)%/) / 100, width, left),
      floor: standing(growth, width, left),
      words: { left: left + indent, top: foot - lines, width: width - indent, height: lines },
    };
  }

  for (const id of Object.keys(LANDSCAPES) as LandscapeId[]) {
    it(`keep every name and reading at ${FLOOR}:1 over the ${id}, in every light and size`, () => {
      const failures: string[] = [];
      for (const [width, height, sources] of [
        [1500, 900, false],
        [1180, 780, false],
        [1500, 900, true],
        [900, 700, false],
        [700, 800, false],
      ] as const) {
        // The art covers the map, centred and standing on its foot (`.journey-stage`).
        const scale = STAGE.width / Math.max(width, (height * STAGE.width) / STAGE.height);
        const shift = (STAGE.width - width * scale) / 2;
        const inArt = (box: Box): Box => ({
          left: box.left * scale + shift,
          top: STAGE.height - (height - box.top) * scale,
          width: box.width * scale,
          height: box.height * scale,
        });
        const { flags } = placesLayout({
          width,
          height,
          filled: [true, true, true, true, true],
          rightSlots: 4,
          sources,
          bottomReserve: 0,
        });
        flags.forEach((box, slot) => {
          if (box === null) throw new Error("a flag is missing");
          const { rock, floor, words } = parts(slot, box);
          const ground = GROUND[slot];
          const low = box.form === "compact" && ground.floor !== null;
          const cutouts = [
            { png: art(low ? LOW_ROCK : ground.rock), box: inArt(rock) },
            ...(ground.floor === null ? [] : [{ png: art(ground.floor), box: inArt(floor) }]),
          ];
          for (const [light, layer] of lights(SCENES[id])) {
            // Each cut-out alone over the art: where they overlap, neither is brighter than both.
            for (const cutout of cutouts) {
              const { brightest } = sampleLabel(
                {
                  landscape: art(LANDSCAPES[id].art),
                  light: layer,
                  glows: glowsOf(SCENES[id]),
                  cutout,
                  scrim: SCRIMS["scrim-strong"],
                  label: inArt(words),
                },
                INK,
              );
              const quiet = over(brightest, { rgb: INK, alpha: 0.8 });
              // The dot is a shape beside words in the ink: 3:1 is its line.
              for (const [what, ink, least] of [
                ["name", INK, FLOOR],
                ["quiet", quiet, FLOOR],
                ["fresh", LANTERN, FLOOR],
                ["warn", WARN, FLOOR],
                ["live dot", LIVE, 3],
              ] as const) {
                const ratio = contrast(ink, brightest);
                if (ratio < least) {
                  failures.push(`${width}×${height} ${slot} ${light} ${what}: ${ratio.toFixed(2)}`);
                }
              }
            }
          }
        });
      }
      expect(failures).toEqual([]);
    });
  }

  it("keep their readings over an open inspector, whose shade reaches up to them", () => {
    const river = readFileSync(join(ROOT, "src/components/graph-journey/river.css"), "utf8");
    const pill = readToken(CSS, "river-pill");
    expect(rule(".place-flag[data-shaded] .place-words::before")).toMatch(
      /var\(--river-scrim\)[^;]*var\(--river-scrim-strong\)/,
    );
    // A reading's line ends this far over the flag's foot.
    const foot = number('.place-flag[data-form="compact"] .place-words', /bottom: (\d+)px/);
    for (const [selector, heights] of [
      [".journey-water-inspector::before", [130, 206, 231]],
      ['.journey-water-inspector[data-expanded="true"]::before', [230, 302, 357]],
    ] as const) {
      const at = river.indexOf(`\n${selector} {`);
      const shade = river.slice(at, river.indexOf("\n}", at));
      const reach = Number(/inset: -(\d+)px 0 0;/.exec(shade)?.[1]);
      // The gradient's stops, from the inspector's foot up: how much of the pill, and where.
      const stops = [
        ...shade.matchAll(
          /(?:var\(--river-pill\) (\d+)%, (?:black|transparent)\)|(transparent)) (\d+)%/g,
        ),
      ].map(([, share, , where]) => ({
        alpha: share === undefined ? 0 : (pill.alpha * Number(share)) / 100,
        where: Number(where) / 100,
      }));
      expect(stops.length, selector).toBeGreaterThanOrEqual(4);
      for (const tall of heights) {
        const here = (tall + overInspector(tall) + foot) / (tall + reach);
        const i = stops.findIndex(({ where }) => where >= here);
        const [low, high] = [stops[i - 1], stops[i]];
        const part = (here - low.where) / (high.where - low.where);
        const veil = { rgb: pill.rgb, alpha: low.alpha + part * (high.alpha - low.alpha) };
        // White under both scrims: no art is brighter.
        const ground = over(over([255, 255, 255], SCRIMS["scrim-strong"]), SCRIMS.scrim);
        for (const ink of [over(ground, { rgb: INK, alpha: 0.8 }), LANTERN, WARN]) {
          expect(
            contrast(over(ink, veil), over(ground, veil)),
            `${selector} at ${tall}px`,
          ).toBeGreaterThanOrEqual(FLOOR);
        }
      }
    }
  });

  it("light the banner the person stands at, and none of its words", () => {
    const glow = rule(".place-flag[data-here]::before");
    const from = /left: calc\(var\(--staff\) - var\(--flag-h\) \* ([\d.]+)\)/.exec(glow);
    const wide = /width: calc\(var\(--flag-h\) \* ([\d.]+)\)/.exec(glow);
    const words = number(".place-words", /--flag-h\) \* ([\d.]+)\)/);
    expect(Number(wide?.[1]) - Number(from?.[1])).toBeLessThanOrEqual(words + 1e-9);
  });

  it("keep each icon at 3:1 on its cloth, in the cloth's own light", () => {
    // The lightest the folds are where the icon is (`cloth.tsx`), with no hour's light over it.
    const lit: Rgba = { rgb: readToken(CSS, "place-fold-lit").rgb, alpha: 0.07 };
    for (const cloth of ["red", "blue", "green", "amber", "jade", "plum"]) {
      const dyed = over(readToken(CSS, `place-${cloth}`).rgb, lit);
      expect(contrast(INK, dyed), cloth).toBeGreaterThanOrEqual(3);
    }
  });

  it("keep a phone's marks at 3:1 on the row's own ground, over the water they stand on", () => {
    const pill = readToken(CSS, "river-pill");
    const share = number(".place-tray", /var\(--river-pill\) (\d+)%, transparent/) / 100;
    for (const id of Object.keys(LANDSCAPES) as LandscapeId[]) {
      const { brightest } = sampleLabel(
        {
          landscape: art(LANDSCAPES[id].art),
          light: null,
          scrim: { ...pill, alpha: pill.alpha * share },
          // The middle of the river at its foot, as a tall narrow map crops it.
          label: { left: px(25), top: py(72), width: px(50), height: py(28) },
        },
        INK,
      );
      // Each mark has a ring of the pill's own colour around it, over the row's.
      const around = over(brightest, pill);
      for (const ink of [LIVE, WARN, LANTERN]) {
        expect(contrast(ink, around), id).toBeGreaterThanOrEqual(3);
      }
    }
  });
});
