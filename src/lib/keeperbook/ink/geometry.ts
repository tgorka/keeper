/** Plane geometry for the ink of a page. All lengths are page units unless a name says otherwise. */

export interface Point {
  readonly x: number;
  readonly y: number;
}

/** An upright box; empty when `x1 < x0`. */
export interface Box {
  readonly x0: number;
  readonly y0: number;
  readonly x1: number;
  readonly y1: number;
}

export const EMPTY_BOX: Box = {
  x0: Number.POSITIVE_INFINITY,
  y0: Number.POSITIVE_INFINITY,
  x1: Number.NEGATIVE_INFINITY,
  y1: Number.NEGATIVE_INFINITY,
};

export function isEmptyBox(box: Box): boolean {
  return !(box.x1 >= box.x0 && box.y1 >= box.y0);
}

export function unionBox(a: Box, b: Box): Box {
  return {
    x0: Math.min(a.x0, b.x0),
    y0: Math.min(a.y0, b.y0),
    x1: Math.max(a.x1, b.x1),
    y1: Math.max(a.y1, b.y1),
  };
}

export function growBox(box: Box, by: number): Box {
  return { x0: box.x0 - by, y0: box.y0 - by, x1: box.x1 + by, y1: box.y1 + by };
}

export function moveBox(box: Box, dx: number, dy: number): Box {
  return { x0: box.x0 + dx, y0: box.y0 + dy, x1: box.x1 + dx, y1: box.y1 + dy };
}

export function boxesTouch(a: Box, b: Box): boolean {
  return a.x0 <= b.x1 && b.x0 <= a.x1 && a.y0 <= b.y1 && b.y0 <= a.y1;
}

export function boxHolds(box: Box, x: number, y: number): boolean {
  return x >= box.x0 && x <= box.x1 && y >= box.y0 && y <= box.y1;
}

export function pointToSegment(
  px: number,
  py: number,
  ax: number,
  ay: number,
  bx: number,
  by: number,
): number {
  const dx = bx - ax;
  const dy = by - ay;
  const length = dx * dx + dy * dy;
  const t = length === 0 ? 0 : Math.min(1, Math.max(0, ((px - ax) * dx + (py - ay) * dy) / length));
  return Math.hypot(px - ax - dx * t, py - ay - dy * t);
}

function side(ax: number, ay: number, bx: number, by: number, cx: number, cy: number): number {
  return (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
}

/** Smallest distance between two segments, 0 where they cross. */
export function segmentToSegment(a: Point, b: Point, c: Point, d: Point): number {
  const s1 = side(a.x, a.y, b.x, b.y, c.x, c.y);
  const s2 = side(a.x, a.y, b.x, b.y, d.x, d.y);
  const s3 = side(c.x, c.y, d.x, d.y, a.x, a.y);
  const s4 = side(c.x, c.y, d.x, d.y, b.x, b.y);
  if (((s1 > 0 && s2 < 0) || (s1 < 0 && s2 > 0)) && ((s3 > 0 && s4 < 0) || (s3 < 0 && s4 > 0))) {
    return 0;
  }
  return Math.min(
    pointToSegment(a.x, a.y, c.x, c.y, d.x, d.y),
    pointToSegment(b.x, b.y, c.x, c.y, d.x, d.y),
    pointToSegment(c.x, c.y, a.x, a.y, b.x, b.y),
    pointToSegment(d.x, d.y, a.x, a.y, b.x, b.y),
  );
}

/** Even-odd test; the polygon closes itself. */
export function inPolygon(polygon: readonly Point[], x: number, y: number): boolean {
  let inside = false;
  for (let i = 0, j = polygon.length - 1; i < polygon.length; j = i++) {
    const a = polygon[i];
    const b = polygon[j];
    if (a.y > y !== b.y > y && x < ((b.x - a.x) * (y - a.y)) / (b.y - a.y) + a.x) {
      inside = !inside;
    }
  }
  return inside;
}

export function boxOfPoints(points: readonly Point[]): Box {
  let box = EMPTY_BOX;
  for (const p of points) {
    box = unionBox(box, { x0: p.x, y0: p.y, x1: p.x, y1: p.y });
  }
  return box;
}
