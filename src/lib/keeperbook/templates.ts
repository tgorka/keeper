/**
 * The paper a page is written on: one description for each template, read by keeper's own drawing and
 * turned into the page's style for a plain browser (`page-style.ts`). Page units, origin at the top left.
 * A wide page repeats the stationery every 1200 units.
 */
import { PAGE_WIDTH, type PageTemplate } from "./types";

/** `guide`: fine lines. `main`: dividers and dots. `label`: words and boxes of the stationery. */
export type PaperTone = "guide" | "main" | "label";

export interface PaperSpec {
  readonly name: string;
  /** Lines from {@link RULE_LEFT} to {@link RULE_RIGHT}, `offsets` within every `step`, from `start` on. */
  readonly rules?: {
    readonly start: number;
    readonly step: number;
    readonly offsets: readonly number[];
    readonly width: number;
    readonly tone: PaperTone;
  };
  readonly dots?: { readonly step: number; readonly radius: number };
  /** Square grid from edge to edge. */
  readonly grid?: { readonly step: number };
  /** Single lines across the paper. */
  readonly bars?: readonly { readonly y: number; readonly tone: PaperTone }[];
  /** A line from `from` down to the end of the page. */
  readonly divider?: { readonly x: number; readonly from: number };
  /** Baseline and left edge of each word. */
  readonly labels?: readonly { readonly x: number; readonly y: number; readonly text: string }[];
  /** A box to tick on every line of `rules`, `above` units over it. */
  readonly boxes?: {
    readonly x: number;
    readonly above: number;
    readonly size: number;
    readonly radius: number;
    readonly stroke: number;
  };
}

export const RULE_LEFT = 60;
export const RULE_RIGHT = 1140;
export const LABEL_SIZE = 16;

const rules = (start: number, step = 40): PaperSpec["rules"] => ({
  start,
  step,
  offsets: [0],
  width: 1,
  tone: "guide",
});

export const TEMPLATES: Readonly<Record<PageTemplate, PaperSpec>> = {
  blank: { name: "Blank" },
  ruled: { name: "Ruled", rules: rules(120) },
  narrow: { name: "Narrow ruled", rules: rules(120, 20) },
  grid: { name: "Grid", grid: { step: 20 } },
  dots: { name: "Dots", dots: { step: 20, radius: 1.05 } },
  board: { name: "Board", dots: { step: 40, radius: 1.8 } },
  cornell: {
    name: "Cornell",
    rules: rules(200),
    bars: [{ y: 120, tone: "main" }],
    divider: { x: 320, from: 120 },
    labels: [
      { x: 60, y: 66, text: "Summary" },
      { x: 60, y: 148, text: "Cues" },
      { x: 340, y: 148, text: "Notes" },
    ],
  },
  meeting: {
    name: "Meeting",
    rules: rules(240),
    bars: [
      { y: 80, tone: "guide" },
      { y: 160, tone: "guide" },
    ],
    divider: { x: 780, from: 160 },
    labels: [
      { x: 60, y: 48, text: "Meeting" },
      { x: 880, y: 48, text: "Date" },
      { x: 60, y: 108, text: "People" },
      { x: 60, y: 188, text: "Notes" },
      { x: 800, y: 188, text: "Next steps" },
    ],
  },
  day: {
    name: "Day",
    rules: rules(160),
    bars: [{ y: 120, tone: "main" }],
    divider: { x: 200, from: 80 },
    labels: [
      { x: 60, y: 66, text: "Date" },
      { x: 60, y: 110, text: "Time" },
      { x: 220, y: 110, text: "Plan" },
    ],
  },
  todo: {
    name: "To-do list",
    rules: rules(120),
    boxes: { x: 68, above: 30, size: 20, radius: 3, stroke: 1.5 },
  },
  music: {
    name: "Music staff",
    rules: { start: 80, step: 120, offsets: [0, 10, 20, 30, 40], width: 1.25, tone: "label" },
  },
};

export const TEMPLATE_IDS = Object.keys(TEMPLATES) as readonly PageTemplate[];

export function isTemplate(name: string): name is PageTemplate {
  return (TEMPLATE_IDS as readonly string[]).includes(name);
}

export interface PaperLine {
  readonly x1: number;
  readonly y1: number;
  readonly x2: number;
  readonly y2: number;
  readonly width: number;
  readonly tone: PaperTone;
}

/** The straight lines of a page between `top` and `bottom`, for whoever draws only what is visible. */
export function paperLines(
  template: PageTemplate,
  page: { readonly width: number; readonly height: number },
  top = 0,
  bottom = page.height,
): PaperLine[] {
  const spec = TEMPLATES[template];
  const out: PaperLine[] = [];
  const level = (y: number, width: number, tone: PaperTone, x1: number, x2: number) => {
    if (y >= top && y <= bottom) out.push({ x1, y1: y, x2, y2: y, width, tone });
  };
  if (spec.grid !== undefined) {
    const { step } = spec.grid;
    for (
      let y = Math.floor(top / step) * step + 0.5;
      y < Math.min(bottom, page.height);
      y += step
    ) {
      level(y, 1, "guide", 0, page.width);
    }
    for (let x = 0.5; x < page.width; x += step) {
      out.push({ x1: x, y1: top, x2: x, y2: bottom, width: 1, tone: "guide" });
    }
  }
  for (let left = 0; left < page.width; left += PAGE_WIDTH) {
    if (spec.rules !== undefined) {
      const { start, step, offsets, width, tone } = spec.rules;
      const first = start + Math.max(0, Math.floor((top - start) / step)) * step;
      const deep = offsets[offsets.length - 1];
      for (let y = first; y <= bottom && y + deep < page.height; y += step) {
        for (const offset of offsets) {
          level(y + offset, width, tone, left + RULE_LEFT, left + RULE_RIGHT);
        }
      }
    }
    for (const bar of spec.bars ?? []) {
      level(bar.y, 1, bar.tone, left + RULE_LEFT, left + RULE_RIGHT);
    }
    if (spec.divider !== undefined && spec.divider.from < bottom) {
      const x = left + spec.divider.x;
      const y1 = Math.max(top, spec.divider.from);
      out.push({ x1: x, y1, x2: x, y2: bottom, width: 1, tone: "main" });
    }
  }
  return out;
}
