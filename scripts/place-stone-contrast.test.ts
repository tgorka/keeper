/**
 * The contrast of a feature's stone (epic-journey-places, OKR-7), measured as
 * `journey-contrast.test.ts` measures the map: every ink of `places.css` over the brightest
 * composited pixel under the stone's face, in the three landscapes and the three lights, wherever
 * the flags leave the stone. Words keep 4.5:1; the live dot, a mark, 3:1.
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { SCENES, type Scene } from "../src/components/graph-journey/ambience.ts";
import { LANDSCAPES, type LandscapeId, STAGE } from "../src/components/graph-journey/layout";
import { ASSET_DIR } from "./lib/journey-art";
import {
  contrast,
  type Glow,
  insidePolygon,
  type LightLayer,
  over,
  type Rgb,
  type Rgba,
  readToken,
  sampleLabel,
} from "./lib/journey-contrast";
import { type Png, readPng } from "./lib/png-alpha";

const ROOT = resolve(__dirname, "..");
const TOKENS = readFileSync(join(ROOT, "src/index.css"), "utf8");
const PLACES = readFileSync(join(ROOT, "src/components/graph-journey/places/places.css"), "utf8");

const INK = readToken(TOKENS, "river-edge-contains").rgb;
const LANTERN = readToken(TOKENS, "river-lantern").rgb;
const PILL = readToken(TOKENS, "river-pill");
const SCRIM = readToken(TOKENS, "river-scrim-strong");
const LINKS = readToken(TOKENS, "river-edge-links-to").rgb;
/** `--face-mist`, the ink of a detail, a note and a time. */
const MIST = over(readToken(TOKENS, "river-jade").rgb, { rgb: INK, alpha: 0.82 });
const [WARN, LIVE, DARK] = ["place-warn", "place-live", "place-dark"].map(
  (name) => readToken(PLACES, name).rgb,
);

/** `color-mix(in srgb, <rgb> <share>, var(--river-pill))`: the pill is translucent, and stays so. */
const onPill = (rgb: Rgb, share: number): Rgba => {
  const alpha = share + (1 - share) * PILL.alpha;
  return { rgb: over(PILL.rgb, { rgb, alpha: share / alpha }), alpha };
};

/** The share of `--<token>` in the first `color-mix` of `property` under `rule`, as drawn. */
function share(rule: string, property: string, token: string): number {
  const at = PLACES.indexOf(`${rule} {`);
  const block = PLACES.slice(at, PLACES.indexOf("}", at));
  const found = new RegExp(`\\b${property}:[^;]*?var\\(--${token}\\) (\\d+)%`).exec(block);
  if (at < 0 || found === null) throw new Error(`no --${token} in ${property} under ${rule}`);
  return Number(found[1]) / 100;
}
const RETURNED = share(
  ".place-row[data-returned]:not(.journey-face-row-selected)",
  "background",
  "journey-ink",
);
const HOVERED = share("\n.place-stone-act:hover", "background", "journey-ink");
const OPTION = share("\n.place-stone-choice-option", "background", "journey-ink");
const CHOSEN = share(
  '\n.place-stone-choice-option[aria-checked="true"]',
  "background",
  "river-lantern",
);
const FRESH = '.place-stone-choice-joined .place-stone-choice-option[aria-checked="true"]';

const PNGS = new Map<string, Png>();
function art(name: string): Png {
  const known = PNGS.get(name);
  if (known !== undefined) return known;
  const dir = join(ROOT, ASSET_DIR);
  const [widest] = readdirSync(dir)
    .filter((file) => file.startsWith(`${name}.`) && file.endsWith(".png"))
    .sort((a, b) => Number(b.split(".")[1]) - Number(a.split(".")[1]));
  if (widest === undefined) throw new Error(`no PNG for ${name}`);
  const png = readPng(join(dir, widest));
  PNGS.set(name, png);
  return png;
}

const px = (x: number) => (x * STAGE.width) / 100;
const py = (y: number) => (y * STAGE.height) / 100;

function lights(scene: Scene): [string, LightLayer | null][] {
  const water = scene.water.map(([x, y]) => [px(x), py(y)]);
  const windows = scene.lanterns.map((l) => ({ x: px(l.x), y: py(l.y), r: px(l.r) }));
  return [
    [
      "soft-shade",
      {
        colour: readToken(TOKENS, "river-shade"),
        spares: (x, y) =>
          insidePolygon(x, y, water) || windows.some((w) => Math.hypot(w.x - x, w.y - y) <= w.r),
      },
    ],
    ["original", null],
    ["dusk", { colour: readToken(TOKENS, "river-dusk") }],
  ];
}

/** Every lantern lit, at the scale `river.css` draws one (`.journey-lantern[data-lit]`). */
const glowsOf = (scene: Scene): Glow[] =>
  scene.lanterns.map((l) => ({ x: px(l.x), y: py(l.y), radius: px(l.r) * 1.45, colour: LANTERN }));

describe("a feature's stone over the art", () => {
  for (const id of Object.keys(LANDSCAPES) as LandscapeId[]) {
    it(`keeps every word legible on the ${id}, in every light`, () => {
      const { art: landscape, recordsCutout, river } = LANDSCAPES[id];
      const failures: string[] = [];
      for (const [light, layer] of lights(SCENES[id])) {
        // Where it stands with no flag up, and lifted by one on the near bank.
        for (const y of [river.y, 49]) {
          const box = { width: px(41), height: py(66), left: px(river.x) - px(20.5), top: 0 };
          box.top = py(y) - box.height / 2;
          const { brightest } = sampleLabel(
            {
              landscape: art(landscape),
              light: layer,
              glows: glowsOf(SCENES[id]),
              cutout: { png: art(recordsCutout), box },
              scrim: SCRIM,
              label: {
                left: box.left + box.width * 0.14,
                top: box.top + box.height * 0.15,
                width: box.width * 0.765,
                height: box.height * 0.72,
              },
            },
            INK,
          );
          const at = (top: Rgba) => over(brightest, top);
          const selected = over(at({ ...PILL, alpha: 0.45 * PILL.alpha }), {
            rgb: LANTERN,
            alpha: 0.14,
          });
          const returned = at({ rgb: INK, alpha: RETURNED });
          const chosen = at(onPill(LANTERN, CHOSEN));
          const least: [string, Rgb, Rgb, number][] = [
            ["a title", INK, brightest, 4.5],
            ["a title, returned to", INK, returned, 4.5],
            ["a detail", MIST, brightest, 4.5],
            ["a detail, selected", MIST, selected, 4.5],
            ["a detail, returned to", MIST, returned, 4.5],
            ["the kicker", LANTERN, brightest, 4.5],
            ["a warning", WARN, brightest, 4.5],
            ["a warning, selected", WARN, selected, 4.5],
            ["a warning, returned to", WARN, returned, 4.5],
            ["the live dot", LIVE, brightest, 3],
            ["an act, hovered", INK, at({ rgb: INK, alpha: HOVERED }), 4.5],
            ["an option", INK, at({ rgb: INK, alpha: OPTION }), 4.5],
            ["an option, chosen", INK, chosen, 4.5],
            [
              "New, chosen",
              over(INK, { rgb: LANTERN, alpha: share(FRESH, "color", "river-lantern") }),
              chosen,
              4.5,
            ],
          ];
          for (const [what, ink, under, floor] of least) {
            const ratio = contrast(ink, under);
            if (ratio < floor) failures.push(`${what}, ${light} at ${y}: ${ratio.toFixed(2)}:1`);
          }
        }
      }
      expect(failures).toEqual([]);
    });

    it(`keeps an edge's name legible on a neighbour of the ${id}`, () => {
      const { art: landscape, right } = LANDSCAPES[id];
      const failures: string[] = [];
      for (const [light, layer] of lights(SCENES[id])) {
        for (const [i, slot] of right.entries()) {
          const png = art(slot.cutout);
          const width = px(slot.scale);
          const height = (width * png.height) / png.width;
          const box = { left: px(slot.x) - width / 2, top: py(slot.y) - height / 2, width, height };
          const label = { ...box, left: box.left + width * 0.06, width: width * 0.88 };
          const glows = glowsOf(SCENES[id]);
          const sample = { landscape: art(landscape), light: layer, glows, scrim: SCRIM };
          const { ratio } = sampleLabel({ ...sample, cutout: { png, box }, label }, LINKS);
          if (ratio < 4.5) failures.push(`stone ${i}, ${light}: ${ratio.toFixed(2)}:1`);
        }
      }
      expect(failures).toEqual([]);
    });
  }

  it("keeps the main act's words dark on its lantern, hovered too", () => {
    expect(contrast(DARK, LANTERN)).toBeGreaterThanOrEqual(4.5);
    expect(
      contrast(
        DARK,
        over(INK, {
          rgb: LANTERN,
          alpha: share("\n.place-stone-act-main:hover", "background", "river-lantern"),
        }),
      ),
    ).toBeGreaterThanOrEqual(4.5);
  });
});
