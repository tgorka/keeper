/**
 * The page's own style (KB/AD-5): what an ordinary browser needs to show a page, on one line of CSS.
 *
 * This file is the one home of a document's colours. They are not keeper's chrome: they travel inside
 * every page and have to be right where there is no keeper. That is why `check:design` lets this file, and no
 * other, write colours as they are, and measures each ink here against the paper it is written on.
 */
import {
  LABEL_SIZE,
  type PaperSpec,
  type PaperTone,
  RULE_LEFT,
  RULE_RIGHT,
  TEMPLATE_IDS,
  TEMPLATES,
} from "./templates";
import { BAND_HEIGHT, INKS, type InkName, MARKERS, PAGE_WIDTH, type TextElement } from "./types";

export type PaperTheme = "light" | "dark";

/** Paper and stationery: `[on light paper, on dark paper]`. */
export const PAPER_COLORS = {
  paper: ["#f4f2ec", "#0d1210"],
  desk: ["#e3e0d6", "#1b221e"],
  dim: ["#5c655e", "#98a49b"],
  guide: ["#d6d5cb", "#29322e"],
  dot: ["#c8c6bb", "#39443e"],
} as const;

export const INK_COLORS: Readonly<Record<(typeof INKS)[number], readonly [string, string]>> = {
  ink: ["#1a1f1c", "#e4e9e4"],
  blue: ["#064e83", "#75bfff"],
  red: ["#982431", "#ff9494"],
  green: ["#00594e", "#57d2bd"],
  orange: ["#854006", "#ffb263"],
  ochre: ["#735006", "#e4c065"],
  teal: ["#075161", "#6fcbdf"],
  grey: ["#58605a", "#bcc6be"],
};

export const MARKER_COLORS: Readonly<Record<(typeof MARKERS)[number], readonly [string, string]>> =
  {
    mark: ["#f4dd93", "#493d16"],
  };

const ALL_INKS: Readonly<Record<InkName, readonly [string, string]>> = {
  ...INK_COLORS,
  ...MARKER_COLORS,
};

export function isInk(name: string): name is InkName {
  return Object.keys(ALL_INKS).includes(name);
}

/** The colour of a named ink as `#rrggbb` on the given paper. */
export function inkColor(ink: InkName, theme: PaperTheme): string {
  return (isInk(ink) ? ALL_INKS[ink] : ALL_INKS.ink)[theme === "light" ? 0 : 1];
}

export function paperColor(role: keyof typeof PAPER_COLORS, theme: PaperTheme): string {
  return PAPER_COLORS[role][theme === "light" ? 0 : 1];
}

export const TONE_COLOR: Readonly<Record<PaperTone, keyof typeof PAPER_COLORS>> = {
  guide: "guide",
  main: "dot",
  label: "dim",
};

/** Size of the words and height of their lines, in page units: every line stands on a band. */
export const TEXT_SIZES: Readonly<
  Record<TextElement["size"], { readonly size: number; readonly line: number }>
> = {
  small: { size: 20, line: 40 },
  body: { size: 26, line: 40 },
  large: { size: 36, line: 40 },
};

/** Stroke widths (tenths of a unit) that are written as a class; the first needs none at all. */
export const WIDTH_CLASSES: readonly number[] = [24, 12, 18, 32, 50, 80, 320];

const SANS = `"Instrument Sans Variable",system-ui,-apple-system,"Segoe UI",Roboto,sans-serif`;
const MONO = `"JetBrains Mono Variable",ui-monospace,Menlo,Consolas,monospace`;

function variables(theme: 0 | 1): string {
  const all = { ...PAPER_COLORS, ...ALL_INKS };
  return Object.entries(all)
    .map(([name, pair]) => `--${name}:${pair[theme]}`)
    .join(";");
}

const tone = (name: PaperTone) => `var(--${TONE_COLOR[name]})`;
/** Shows what lies between the margins of each 1200 units. */
const BETWEEN_MARGINS = `linear-gradient(90deg,#0000 ${RULE_LEFT}px,#000 0 ${RULE_RIGHT}px,#0000 0) 0 0/${PAGE_WIDTH}px 100%`;

function mask(shapes: string, height: number, repeat: string): string {
  const svg = `<svg xmlns='http://www.w3.org/2000/svg' width='${PAGE_WIDTH}' height='${height}'>${shapes}</svg>`;
  const address = svg.replace(/[<>#%]/g, (sign) => `%${sign.charCodeAt(0).toString(16)}`);
  return `url("data:image/svg+xml,${address}") 0 0 ${repeat}`;
}

function templateCss(id: string, spec: PaperSpec): string {
  let out = "";
  const layers: string[] = [];
  for (const bar of spec.bars ?? []) {
    layers.push(
      `linear-gradient(90deg,#0000 ${RULE_LEFT}px,${tone(bar.tone)} 0 ${RULE_RIGHT}px,#0000 0) 0 ${bar.y}px/${PAGE_WIDTH}px 1px repeat-x`,
    );
  }
  if (spec.divider !== undefined) {
    const { x, from } = spec.divider;
    layers.push(
      `linear-gradient(90deg,#0000 ${x}px,${tone("main")} 0 ${x + 1}px,#0000 0) 0 ${from}px/${PAGE_WIDTH}px 100% repeat-x`,
    );
  }
  if (spec.grid !== undefined) {
    const { step } = spec.grid;
    const line = `${tone("guide")} 1px,#0000 0`;
    layers.push(`linear-gradient(${line}) 0 0/${step}px ${step}px`);
    layers.push(`linear-gradient(90deg,${line}) 0 0/${step}px ${step}px`);
  }
  if (spec.dots !== undefined) {
    const { step, radius } = spec.dots;
    layers.push(
      `radial-gradient(circle,${tone("main")} ${radius - 0.25}px,#0000 ${radius + 0.25}px) 0 0/${step}px ${step}px`,
    );
  }
  if (layers.length > 0) out += `.${id}{background:${layers.join(",")} var(--paper)}`;
  if (spec.rules !== undefined) {
    const { start, step, offsets, width, tone: color } = spec.rules;
    const stops = offsets.map((y) => `#0000 ${y}px,${tone(color)} 0 ${y + width}px,#0000 0`);
    const complete =
      offsets.length > 1 ? `;height:round(down,calc(100% - ${start - step + 41}px),${step}px)` : "";
    out += `.${id}:before{top:${start}px;background:linear-gradient(${stops.join(",")}) 0 0/100% ${step}px;mask:${BETWEEN_MARGINS}${complete}}`;
    if (spec.boxes !== undefined) {
      const { x, above, size, radius, stroke } = spec.boxes;
      const box = `<rect x='${x}' y='${step - above}' width='${size}' height='${size}' rx='${radius}' fill='none' stroke='#000' stroke-width='${stroke}'/>`;
      out += `.${id}:after{top:${start - step}px;background:var(--dim);mask:${mask(box, step, "repeat")}}`;
    }
  }
  if (spec.labels !== undefined) {
    const words = spec.labels
      .map(({ x, y, text }) => `<text x='${x}' y='${y}'>${text}</text>`)
      .join("");
    const group = `<g font-family='system-ui,sans-serif' font-size='${LABEL_SIZE}' font-weight='500'>${words}</g>`;
    out += `.${id}:after{background:var(--dim);mask:${mask(group, 200, "repeat-x")}}`;
  }
  return out;
}

function buildStyle(): string {
  const named = [...INKS, ...MARKERS].filter((name) => name !== "ink");
  return [
    "/* keeper page style 1 */",
    `:root{color-scheme:light;${variables(0)}}`,
    `@media(prefers-color-scheme:dark){:root:not([data-theme=light]){color-scheme:dark;${variables(1)}}}`,
    `:root[data-theme=dark]{color-scheme:dark;${variables(1)}}`,
    "body{margin:0;background:var(--desk)}",
    "main{position:relative;isolation:isolate;margin:0 auto;background:var(--paper);print-color-adjust:exact;-webkit-print-color-adjust:exact}",
    'main:before,main:after{content:"";position:absolute;inset:0;z-index:-1;pointer-events:none}',
    // No size and no colour: letters a merge left loose between the elements do not show.
    `section{position:relative;height:${BAND_HEIGHT}px;font-size:0;color:#0000}`,
    ".s,.t,.i{position:absolute;color:var(--ink)}",
    ".i{z-index:2}.t{z-index:3}.s{z-index:4}.marker{z-index:1}",
    `.s{width:1px;height:1px;overflow:visible;pointer-events:none;fill:none;stroke:currentColor;stroke-width:${WIDTH_CLASSES[0]};stroke-linecap:round;stroke-linejoin:round}.s path{transform:scale(.1)}`,
    ...WIDTH_CLASSES.slice(1).map((width) => `.w${width}{stroke-width:${width}}`),
    ...named.map((name) => `.${name}{color:var(--${name})}`),
    `.t{font:400 ${TEXT_SIZES.body.size}px/${TEXT_SIZES.body.line}px ${SANS};min-height:${BAND_HEIGHT}px;white-space:pre-wrap;overflow-wrap:anywhere}`,
    ...(["small", "large"] as const).map(
      (name) => `.${name}{font-size:${TEXT_SIZES[name].size}px}`,
    ),
    ".u,.v{display:none}",
    `.t b{font-weight:600}.t a{color:inherit}.t mark{background:var(--mark);color:inherit}.t code{font:.9em ${MONO}}`,
    ".t ul,.t ol{margin:0;padding:0 0 0 1.3em}.t .todo{list-style:none}.todo li{position:relative}",
    '.todo li:before{content:"";position:absolute;left:-1.2em;top:10px;width:16px;height:16px;border:2px solid var(--dim);border-radius:3px}',
    ".todo .done{text-decoration:line-through}.todo .done:before{background:var(--dim)}",
    ...TEMPLATE_IDS.map((id) => templateCss(id, TEMPLATES[id])),
  ].join("");
}

/** The whole style of a page, on one line and without a closing tag in it. */
export const PAGE_STYLE: string = buildStyle();
