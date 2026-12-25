import { strokeShape } from "@/lib/keeperbook/ink/stroke-shape";
import {
  BAND_HEIGHT,
  type NewElement,
  type PageDoc,
  type PageElement,
  type PageOp,
} from "@/lib/keeperbook/types";

/** The page grows when something ends nearer to its end than this, by this many rows. */
const GROW_WITHIN = 8 * BAND_HEIGHT;
const GROW_ROWS = 20;

export interface PageBox {
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

const tops = new WeakMap<PageDoc["bands"], ReadonlyMap<string, number>>();

/** Upper edge of every band in page units. */
export function bandTops(bands: PageDoc["bands"]): ReadonlyMap<string, number> {
  let known = tops.get(bands);
  if (known === undefined) {
    known = new Map(bands.map((band, i) => [band.id, i * BAND_HEIGHT]));
    tops.set(bands, known);
  }
  return known;
}

export const topOf = (doc: PageDoc, element: { readonly band: string; readonly y: number }) =>
  (bandTops(doc.bands).get(element.band) ?? 0) + element.y;

/** The band that holds the height `y` of the page, and what is left of `y` in it. */
export function placeAt(doc: PageDoc, y: number): { readonly band: string; readonly y: number } {
  const index = Math.min(doc.bands.length - 1, Math.max(0, Math.floor(y / BAND_HEIGHT)));
  return { band: doc.bands[index]?.id ?? "", y: y - index * BAND_HEIGHT };
}

/** `heights`: how tall the words of each text box stand at the moment. */
export function boxOf(
  doc: PageDoc,
  element: PageElement,
  heights: ReadonlyMap<string, number>,
): PageBox {
  const y = topOf(doc, element);
  if (element.type === "image") return { x: element.x, y, w: element.w, h: element.h };
  if (element.type === "text") {
    return { x: element.x, y, w: element.w, h: heights.get(element.id) ?? BAND_HEIGHT };
  }
  const { box } = strokeShape(element);
  return { x: element.x + box.x0, y: y + box.y0, w: box.x1 - box.x0, h: box.y1 - box.y0 };
}

/** The rows a page needs so that something can end at `bottom`; nothing when there are enough. */
export function growthFor(doc: PageDoc, bottom: number): readonly PageOp[] {
  const short = bottom + GROW_WITHIN - doc.bands.length * BAND_HEIGHT;
  if (short <= 0) return [];
  const count = Math.ceil(short / (GROW_ROWS * BAND_HEIGHT)) * GROW_ROWS;
  return [{ kind: "room", before: null, count }];
}

const NO_HEIGHTS: ReadonlyMap<string, number> = new Map();

/** Whether anything on the page reaches past `x`. */
export function reachesPast(doc: PageDoc, x: number): boolean {
  for (const element of doc.elements.values()) {
    const box = boxOf(doc, element, NO_HEIGHTS);
    if (box.x + box.w > x) return true;
  }
  return false;
}

/** The elements moved by whole units, none past an edge of the page. */
export function moved(
  doc: PageDoc,
  elements: readonly PageElement[],
  heights: ReadonlyMap<string, number>,
  dx: number,
  dy: number,
): readonly PageElement[] {
  const boxes = elements.map((element) => boxOf(doc, element, heights));
  const left = Math.min(...boxes.map((box) => box.x));
  const right = Math.max(...boxes.map((box) => box.x + box.w));
  const top = Math.min(...boxes.map((box) => box.y));
  const x = Math.max(-left, Math.min(doc.meta.width - right, dx));
  const y = Math.max(-top, dy);
  if (x === 0 && y === 0) return [];
  return elements.map((element) => ({
    ...element,
    x: element.x + x,
    ...placeAt(doc, topOf(doc, element) + y),
  }));
}

/** The elements made larger or smaller about their upper left corner; `[]` when that does not fit. */
export function resized(
  doc: PageDoc,
  elements: readonly PageElement[],
  heights: ReadonlyMap<string, number>,
  factor: number,
): readonly PageElement[] {
  const boxes = elements.map((element) => boxOf(doc, element, heights));
  const left = Math.min(...boxes.map((box) => box.x));
  const top = Math.min(...boxes.map((box) => box.y));
  const right = Math.max(...boxes.map((box) => box.x + box.w));
  if (left + (right - left) * factor > doc.meta.width) return [];
  const round = (value: number) => Math.round(value * 10) / 10;
  return elements.map((element) => {
    const at = {
      x: round(left + (element.x - left) * factor),
      ...placeAt(doc, round(top + (topOf(doc, element) - top) * factor)),
    };
    if (element.type === "stroke") {
      return {
        ...element,
        ...at,
        width: round(element.width * factor),
        points: element.points.map((value) => Math.round(value * factor)),
      };
    }
    if (element.type === "image") {
      return { ...element, ...at, w: round(element.w * factor), h: round(element.h * factor) };
    }
    return { ...element, ...at, w: Math.max(80, round(element.w * factor)) };
  });
}

/** An element of this person that is not on the page yet. */
export const fresh = <T extends NewElement>(
  id: string,
  element: T,
): T & { id: string; rev: 1 } => ({
  ...element,
  id,
  rev: 1,
});
