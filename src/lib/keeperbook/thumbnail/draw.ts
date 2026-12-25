import { outline } from "../ink/outline";
import { strokeShape } from "../ink/stroke-shape";
import { inkColor, type PaperTheme, paperColor, TEXT_SIZES, TONE_COLOR } from "../page-style";
import { LABEL_SIZE, type PaperTone, paperLines, TEMPLATES } from "../templates";
import {
  BAND_HEIGHT,
  type ImageElement,
  PAGE_WIDTH,
  type PageDoc,
  type PageTemplate,
  type StrokeElement,
  type TextElement,
} from "../types";
import type { Pace } from "./pace";
import { type Run, wordLines } from "./words";

const SANS = `"Instrument Sans Variable", system-ui, sans-serif`;
const MONO = `"JetBrains Mono Variable", ui-monospace, monospace`;
/** From the middle of a line of words down to their baseline, as a part of their size. */
const BASELINE = 0.36;
/** One level of a list, as a part of the size of the words. */
const INDENT = 1.3;

export interface DrawOptions {
  readonly theme: PaperTheme;
  /** How much of the page is seen, in page units from its top. */
  readonly height: number;
  /** Ink is drawn at least this wide, in page units, so that it is seen when it is small. */
  readonly finest: number;
  /** A picture of the page that is on this device already, else `null`. */
  readonly picture: (src: string) => Promise<ImageBitmap | null>;
  readonly pace: Pace;
}

/**
 * Draws the top of a page into `ctx`, whose units are page units. Answers whether everything was at hand.
 */
export async function drawPage(
  ctx: CanvasRenderingContext2D,
  doc: PageDoc,
  options: DrawOptions,
): Promise<boolean> {
  const { theme, height, pace } = options;
  drawPaper(ctx, doc.meta.template, doc.meta.width, height, theme);
  const tops = new Map(doc.bands.map((band, i) => [band.id, i * BAND_HEIGHT]));
  let whole = true;
  for (const element of doc.elements.values()) {
    const band = tops.get(element.band);
    if (band === undefined) {
      continue;
    }
    const top = band + element.y;
    if (element.type === "stroke") {
      drawStroke(ctx, element, top, options);
    } else if (top < height) {
      if (element.type === "text") {
        drawWords(ctx, element, top, height, theme);
      } else {
        whole = (await drawPicture(ctx, element, top, options)) && whole;
      }
    }
    await pace.breathe();
  }
  return whole;
}

function drawPaper(
  ctx: CanvasRenderingContext2D,
  template: PageTemplate,
  width: number,
  height: number,
  theme: PaperTheme,
): void {
  const tone = (name: PaperTone) => paperColor(TONE_COLOR[name], theme);
  const spec = TEMPLATES[template];
  ctx.fillStyle = paperColor("paper", theme);
  ctx.fillRect(0, 0, width, height);
  // The paper goes on below the picture: a short page shows as much of it as a long one.
  const page = { width, height: height + PAGE_WIDTH };
  for (const line of paperLines(template, page, 0, height)) {
    ctx.strokeStyle = tone(line.tone);
    ctx.lineWidth = line.width;
    ctx.beginPath();
    ctx.moveTo(line.x1, line.y1);
    ctx.lineTo(line.x2, line.y2);
    ctx.stroke();
  }
  if (spec.dots !== undefined) {
    const { step, radius } = spec.dots;
    ctx.fillStyle = tone("main");
    ctx.beginPath();
    for (let y = step / 2; y < height + radius; y += step) {
      for (let x = step / 2; x < width; x += step) {
        ctx.moveTo(x + radius, y);
        ctx.arc(x, y, radius, 0, Math.PI * 2);
      }
    }
    ctx.fill();
  }
  for (let left = 0; left < width; left += PAGE_WIDTH) {
    if (spec.boxes !== undefined && spec.rules !== undefined) {
      const { x, above, size, stroke } = spec.boxes;
      ctx.strokeStyle = tone("label");
      ctx.lineWidth = stroke;
      for (let y = spec.rules.start - above; y < height; y += spec.rules.step) {
        // Its round corners are less than a pixel here and would make a ring of it.
        ctx.strokeRect(left + x, y, size, size);
      }
    }
    ctx.fillStyle = tone("label");
    ctx.font = `500 ${LABEL_SIZE}px ${SANS}`;
    for (const label of spec.labels ?? []) {
      ctx.fillText(label.text, left + label.x, label.y);
    }
  }
}

function drawStroke(
  ctx: CanvasRenderingContext2D,
  stroke: StrokeElement,
  top: number,
  { height, theme, finest }: DrawOptions,
): void {
  const { line, box } = strokeShape(stroke);
  if (top + box.y0 >= height || top + box.y1 <= 0) {
    return;
  }
  ctx.save();
  ctx.translate(stroke.x, top);
  ctx.fillStyle = inkColor(stroke.ink, theme);
  ctx.beginPath();
  outline(
    ctx,
    line.map((point) => (point.r * 2 < finest ? { ...point, r: finest / 2 } : point)),
  );
  ctx.fill();
  ctx.restore();
}

function drawWords(
  ctx: CanvasRenderingContext2D,
  box: TextElement,
  top: number,
  height: number,
  theme: PaperTheme,
): void {
  const { size, line } = TEXT_SIZES[box.size];
  const ink = inkColor(box.ink, theme);
  const dim = paperColor("dim", theme);
  const setFont = (run: Run) => {
    const slope = run.italic ? "italic " : "";
    ctx.font = run.code
      ? `${slope}${run.bold ? 600 : 400} ${size * 0.9}px ${MONO}`
      : `${slope}${run.bold ? 600 : 400} ${size}px ${SANS}`;
  };
  const measure = (text: string, run: Run) => {
    setFont(run);
    return ctx.measureText(text).width;
  };
  const most = Math.ceil((height - top) / line);
  const lines = wordLines(box.html, box.w, most, INDENT * size, measure);
  lines.forEach(({ runs, indent, bullet }, i) => {
    const left = box.x + indent * INDENT * size;
    const middle = top + i * line + line / 2;
    if (bullet === "dot") {
      ctx.fillStyle = ink;
      ctx.beginPath();
      ctx.arc(left - 0.6 * size, middle, 0.1 * size, 0, Math.PI * 2);
      ctx.fill();
    } else if (bullet !== null) {
      ctx.strokeStyle = dim;
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.roundRect(left - 1.2 * size + 1, middle - 9, 18, 18, 3);
      ctx.stroke();
      if (bullet === "done") {
        ctx.fillStyle = dim;
        ctx.fill();
      }
    }
    for (const run of runs) {
      const x = left + run.x;
      if (run.marked) {
        ctx.fillStyle = inkColor("mark", theme);
        ctx.fillRect(x, middle - size * 0.6, run.width, size * 1.2);
      }
      setFont(run);
      ctx.fillStyle = ink;
      ctx.fillText(run.text, x, middle + size * BASELINE);
      if (run.struck) {
        ctx.fillRect(x, middle, run.width, Math.max(1, size / 16));
      }
    }
  });
}

async function drawPicture(
  ctx: CanvasRenderingContext2D,
  image: ImageElement,
  top: number,
  { picture, theme }: DrawOptions,
): Promise<boolean> {
  const bitmap = await picture(image.src);
  if (bitmap === null) {
    // It keeps its place, as on the page.
    ctx.fillStyle = paperColor("desk", theme);
    ctx.fillRect(image.x, top, image.w, image.h);
    return false;
  }
  ctx.drawImage(bitmap, image.x, top, image.w, image.h);
  bitmap.close();
  return true;
}
