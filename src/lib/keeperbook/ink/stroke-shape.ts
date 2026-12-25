import type { StrokeElement } from "../types";
import { curveThrough, type InkPoint, radiusOf } from "./curve";
import { SAVED_DEVIATION } from "./finish";
import type { Box } from "./geometry";

/** What drawing and hitting need of a saved stroke, counted from the element's own `x`/`y`. */
export interface StrokeShape {
  /** Saved points in units, not yet curved. */
  readonly points: readonly InkPoint[];
  /** The drawn centre line. */
  readonly line: readonly InkPoint[];
  /** Everything the stroke covers, its width included. */
  readonly box: Box;
  readonly even: boolean;
}

const shapes = new WeakMap<StrokeElement, StrokeShape>();

/** Elements never change in place, so a shape is worked out once. */
export function strokeShape(stroke: StrokeElement): StrokeShape {
  const known = shapes.get(stroke);
  if (known) {
    return known;
  }
  const points: InkPoint[] = [];
  let x0 = Number.POSITIVE_INFINITY;
  let y0 = Number.POSITIVE_INFINITY;
  let x1 = Number.NEGATIVE_INFINITY;
  let y1 = Number.NEGATIVE_INFINITY;
  for (let i = 0; i + 1 < stroke.points.length; i += 2) {
    const x = stroke.points[i] / 10;
    const y = stroke.points[i + 1] / 10;
    const r = radiusOf(stroke.width, stroke.pressure?.[i / 2] ?? null);
    points.push({ x, y, r });
    x0 = Math.min(x0, x - r);
    y0 = Math.min(y0, y - r);
    x1 = Math.max(x1, x + r);
    y1 = Math.max(y1, y + r);
  }
  const shape: StrokeShape = {
    points,
    line: curveThrough(points, SAVED_DEVIATION),
    box: {
      x0: x0 - SAVED_DEVIATION,
      y0: y0 - SAVED_DEVIATION,
      x1: x1 + SAVED_DEVIATION,
      y1: y1 + SAVED_DEVIATION,
    },
    even: stroke.pressure === null,
  };
  shapes.set(stroke, shape);
  return shape;
}
