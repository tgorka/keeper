/**
 * The panel's inks over the art (OKR-7, ux DESIGN.md): 4.5:1 or more on the bar's veil, in every
 * light and landscape, word by word over the pixels it stands on.
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, it } from "vitest";
import {
  contrast,
  type LightLayer,
  over,
  type Rgb,
  readToken,
  sampleLabel,
} from "../../../../scripts/lib/journey-contrast";
import { readPng } from "../../../../scripts/lib/png-alpha";
import { LANDSCAPES, STAGE } from "../layout";

const ROOT = join(__dirname, "../../../..");
const CSS = readFileSync(join(ROOT, "src/index.css"), "utf8");
const SHEET = readFileSync(join(__dirname, "cypher.css"), "utf8");
const colour = (name: string) => readToken(CSS, name);

/**
 * The bar's veil: shares of `--river-pill` by the distance from the top centre, in an ellipse as
 * large as what is unfolded asks (the bar's own sheet draws it and measures its own words on it).
 */
const VEIL: [at: number, share: number][] = [
  [0, 0.92],
  [0.44, 0.92],
  [0.63, 0.82],
  [0.83, 0.34],
  [1, 0],
];
function veilAt(far: number): number {
  const next = Math.max(
    1,
    VEIL.findIndex(([at]) => at >= far),
  );
  const [[a, x], [b, y]] = [VEIL[next - 1], VEIL[next]];
  return x + ((y - x) * (far - a)) / (b - a);
}
/** The map in a window of 1780×1250, and the panel at its tallest: a long query and sentence. */
const MAP = { width: 1624, height: 1250 };
const PANEL = { width: 760, height: 640, top: 14 };
/** Sunk stones show through at three tenths, and a word fills half the cell it stands in. */
const SUNK = 0.15;

/** The field at its tallest, and the share of `--river-pill` it lays over the veil. */
const FIELD = 252;
const share = (rule: string, token: string) => {
  const found = new RegExp(`var\\(--${token}\\) (\\d+)%`).exec(SHEET.slice(SHEET.indexOf(rule)));
  if (!SHEET.includes(rule) || found === null) throw new Error(`no ${token} in ${rule}`);
  return Number(found[1]) / 100;
};

const CREAM = colour("river-edge-contains").rgb;
/** In the field, on its ground: the inks as they are. */
const WRITTEN: Record<string, Rgb> = {
  text: CREAM,
  keyword: colour("river-lantern").rgb,
  kind: colour("river-code-kind").rgb,
  relation: colour("river-code-relation").rgb,
  string: colour("river-code-string").rgb,
  function: colour("river-code-function").rgb,
};
/** Under it, on the veil alone: mixed with the text's own. */
const lighter = (rule: string, ink: string): Rgb =>
  over(CREAM, { rgb: colour(`river-code-${ink}`).rgb, alpha: share(rule, `river-code-${ink}`) });
const LISTED: Record<string, Rgb> = {
  words: CREAM,
  "a kind": lighter(".cypher-name-kind {", "kind"),
  "a relation": lighter(".cypher-name-relation {", "relation"),
  "a tag": lighter(".cypher-name-tag {", "string"),
  "a mistake": lighter(".cypher-problem {", "relation"),
};
const LIGHTS: [string, LightLayer | null][] = [
  ["original", null],
  ["soft shade", { colour: colour("river-shade") }],
  ["dusk", { colour: colour("river-dusk") }],
];

/** The faintest the panel draws words that say something. */
const FAINTEST = Math.min(
  ...[...SHEET.matchAll(/([^{}]+)\{[^{}]*?\bopacity: (0\.\d+);/g)]
    .filter(([, rule]) => !/disabled|placeholder|quiet/.test(rule))
    .map(([, , opacity]) => Number(opacity)),
);

it("defines the syntax inks once a theme, and draws with nothing else", () => {
  for (const ink of ["keyword", "kind", "relation", "string", "function"]) {
    expect(CSS.match(new RegExp(`--river-code-${ink}:`, "g"))).toHaveLength(2);
    expect(SHEET).toContain(`var(--river-code-${ink})`);
  }
  expect(SHEET.match(/#[0-9a-f]{3,8}\b/gi)).toEqual(["#14211c", "#000"]);
});

it.each(
  Object.keys(LANDSCAPES) as (keyof typeof LANDSCAPES)[],
)("keeps every ink at 4.5:1 over the %s, in every light", (id) => {
  const landscape = readPng(
    join(ROOT, `src/assets/graph-journey/${LANDSCAPES[id].art}.${STAGE.width}.png`),
  );
  const pill = colour("river-pill");
  const scale = Math.max(MAP.width / STAGE.width, MAP.height / STAGE.height);
  const left = (MAP.width - STAGE.width * scale) / 2;
  const up = MAP.height - STAGE.height * scale;
  const worst: Record<string, number> = {};
  for (const [light, layer] of LIGHTS) {
    for (let y = 0; y < PANEL.height; y += 20) {
      for (let x = 16; x < PANEL.width - 16; x += 40) {
        const label = {
          left: ((MAP.width - PANEL.width) / 2 + x - left) / scale,
          top: (PANEL.top + y - up) / scale,
          width: 40 / scale,
          height: 20 / scale,
        };
        const bare = { rgb: pill.rgb, alpha: 0 };
        const { brightest } = sampleLabel({ landscape, light: layer, scrim: bare, label }, CREAM);
        const middle = PANEL.width / 2;
        const far = Math.hypot(
          Math.max(Math.abs(x - middle), Math.abs(x + 40 - middle)) / (PANEL.width * 1.25),
          (PANEL.top + y + 20) / (PANEL.height * 1.86 + 112),
        );
        const under = over(brightest, { rgb: CREAM, alpha: SUNK });
        const veil = over(under, { rgb: pill.rgb, alpha: pill.alpha * veilAt(far) });
        const field = y < FIELD;
        const laid = pill.alpha * share(".cypher-field {", "river-pill");
        const ground = field ? over(veil, { rgb: pill.rgb, alpha: laid }) : veil;
        for (const [name, ink] of Object.entries(field ? WRITTEN : { ...LISTED, quiet: CREAM })) {
          const drawn = over(ground, { rgb: ink, alpha: name === "quiet" ? FAINTEST : 1 });
          const which = `${name}, ${light}`;
          worst[which] = Math.min(worst[which] ?? 21, contrast(drawn, ground));
        }
      }
    }
  }
  const faint = Object.entries(worst).filter(([, ratio]) => ratio < 4.5);
  expect(faint.map(([which, ratio]) => `${which}: ${ratio.toFixed(2)}:1`)).toEqual([]);
});
