import { type Box, EMPTY_BOX, unionBox } from "@/lib/keeperbook/ink/geometry";
import { newElementId } from "@/lib/keeperbook/ink/id";
import { BAND_HEIGHT, type InkName, MARKERS, type PageElement } from "@/lib/keeperbook/types";
import { type PageLayout, tenth } from "./layout";

/** Something taken from its band: `y` counts from the top of the page. */
export interface LooseElement {
  readonly element: PageElement;
  readonly y: number;
}

export const loosen = (layout: PageLayout, element: PageElement): LooseElement => ({
  element,
  y: layout.top(element.band) + element.y,
});

/** Puts an element at a height of the page, into the band it begins in. */
export function settle<T extends PageElement>(layout: PageLayout, element: T, y: number): T {
  const row = layout.rowAt(y);
  return { ...element, band: layout.doc.bands[row].id, y: tenth(y - row * BAND_HEIGHT) };
}

/** Lowest row that must exist for these elements to stand in the band they begin in. */
export function lastRowOf(loose: readonly LooseElement[]): number {
  return loose.reduce((row, { y }) => Math.max(row, Math.floor(y / BAND_HEIGHT)), 0);
}

export function moved(loose: readonly LooseElement[], dx: number, dy: number): LooseElement[] {
  return loose.map(({ element, y }) => ({
    element: { ...element, x: tenth(element.x + dx) },
    y: y + dy,
  }));
}

/** Scales about a fixed point. Words keep their size: only the width of their box follows. */
export function scaled(
  loose: readonly LooseElement[],
  by: number,
  ox: number,
  oy: number,
): LooseElement[] {
  return loose.map(({ element, y }) => {
    const x = tenth(ox + (element.x - ox) * by);
    const to = oy + (y - oy) * by;
    if (element.type === "stroke") {
      return {
        element: {
          ...element,
          x,
          width: Math.max(0.5, tenth(element.width * by)),
          points: element.points.map((v) => Math.round(v * by) + 0),
        },
        y: to,
      };
    }
    if (element.type === "image") {
      return {
        element: { ...element, x, w: tenth(element.w * by), h: tenth(element.h * by) },
        y: to,
      };
    }
    return { element: { ...element, x, w: Math.max(BAND_HEIGHT, tenth(element.w * by)) }, y: to };
  });
}

/** The step a drag may take: nothing leaves the page sideways or over its top. */
export function heldStep(box: Box, dx: number, dy: number, width: number): [number, number] {
  return [
    Math.max(Math.min(0, -box.x0), Math.min(Math.max(0, width - box.x1), dx)),
    Math.max(Math.min(0, -box.y0), dy),
  ];
}

/** The largest scale up to `by` that keeps the box on the page, never below a tenth. */
export function heldScale(box: Box, by: number, ox: number, oy: number, width: number): number {
  let most = 6;
  const limit = (reach: number, room: number) => {
    if (reach > 0) {
      most = Math.min(most, Math.max(1, room / reach));
    }
  };
  limit(ox - box.x0, ox);
  limit(box.x1 - ox, width - ox);
  limit(oy - box.y0, oy);
  return Math.max(0.12, Math.min(most, by));
}

export const renewed = (loose: readonly LooseElement[]): LooseElement[] =>
  loose.map(({ element, y }) => ({ element: { ...element, id: newElementId(), rev: 1 }, y }));

/** The elements that take the ink: a highlight only a highlighter's, all others only a pen's. Pictures have none. */
export function recoloured(elements: readonly PageElement[], ink: InkName): PageElement[] {
  const forMarks = (MARKERS as readonly string[]).includes(ink);
  return elements.flatMap((element) =>
    element.type === "image" ||
    element.ink === ink ||
    (element.type === "stroke" && element.kind === "marker") !== forMarks
      ? []
      : [{ ...element, ink }],
  );
}

export const unionOf = (boxes: readonly Box[]): Box => boxes.reduce(unionBox, EMPTY_BOX);

export type Corner = 0 | 1 | 2 | 3;

const PADDING = 6;
const LEAST_FRAME = 44;
const CORNER_REACH = 22;

/** The frame drawn around a selection: 6 pixels out, at least 44 wide and high. */
export function frameOf(box: Box, scale: number): Box {
  const dx = Math.max(PADDING / scale, (LEAST_FRAME / scale - (box.x1 - box.x0)) / 2);
  const dy = Math.max(PADDING / scale, (LEAST_FRAME / scale - (box.y1 - box.y0)) / 2);
  return { x0: box.x0 - dx, y0: box.y0 - dy, x1: box.x1 + dx, y1: box.y1 + dy };
}

export const cornersOf = (frame: Box): readonly (readonly [number, number])[] => [
  [frame.x0, frame.y0],
  [frame.x1, frame.y0],
  [frame.x1, frame.y1],
  [frame.x0, frame.y1],
];

/** What a press at a place of the page takes hold of. A small frame gives its inside to moving. */
export function grip(frame: Box, scale: number, x: number, y: number): Corner | "move" | null {
  const inside = x >= frame.x0 && x <= frame.x1 && y >= frame.y0 && y <= frame.y1;
  const reach = CORNER_REACH / scale;
  const small = Math.min(frame.x1 - frame.x0, frame.y1 - frame.y0) < 3 * reach;
  if (inside && small) {
    return "move";
  }
  const corner = cornersOf(frame).findIndex(([cx, cy]) => Math.hypot(cx - x, cy - y) <= reach);
  return corner >= 0 ? (corner as Corner) : inside ? "move" : null;
}
