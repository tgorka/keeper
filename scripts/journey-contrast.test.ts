/**
 * The contrast sampler (journey E02 S5; E02-REQ-45, OKR-7): every stone slot of the bend, the
 * bridge and the falls — river (on each cut-out it may take), parent, right bank and sources —
 * under Soft shade, Original and Dusk, with the scrim the slot
 * names: the label's cream ink is 4.5:1 or more over the brightest composited pixel under the
 * label's largest box, every lantern lit. So are the words that float over the map's top edge. A slot that fails takes `scrim-strong` in `slots.json`.
 *
 * Measured on the COMMITTED derived art (`src/assets/graph-journey/<name>.<w>.png`), the frame the
 * map draws (the stones' plane covers the art one to one).
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { SCENES, type Scene } from "../src/components/graph-journey/ambience.ts";
import {
  LABEL_MAX_HEIGHT,
  LABEL_MAX_WIDTH,
  LANDSCAPES,
  type LandscapeId,
  type Slot,
  STAGE,
} from "../src/components/graph-journey/layout";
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

  it(`keeps the breadcrumb, the search field and Options at ${FLOOR}:1 over any sky`, () => {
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
        "the breadcrumb and Options",
        ".journey-topline :is(.journey-breadcrumb, .journey-map-options) {",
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
});
