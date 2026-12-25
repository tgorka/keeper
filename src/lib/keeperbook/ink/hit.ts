import type { InkPoint } from "./curve";
import { inPolygon, type Point, pointToSegment, segmentToSegment } from "./geometry";

/** Whether a round tip of radius `reach` drawn from `a` to `b` touches the line. */
export function touches(line: readonly InkPoint[], a: Point, b: Point, reach: number): boolean {
  if (line.length === 1) {
    return pointToSegment(line[0].x, line[0].y, a.x, a.y, b.x, b.y) <= reach + line[0].r;
  }
  for (let i = 1; i < line.length; i += 1) {
    const p = line[i - 1];
    const q = line[i];
    if (segmentToSegment(p, q, a, b) <= reach + Math.max(p.r, q.r)) {
      return true;
    }
  }
  return false;
}

/** Whether at least half of the line's points lie in the loop. */
export function mostlyInside(line: readonly Point[], loop: readonly Point[]): boolean {
  let inside = 0;
  for (const p of line) {
    if (inPolygon(loop, p.x, p.y)) {
      inside += 1;
    }
  }
  return inside * 2 >= line.length;
}

const between = (p: InkPoint, q: InkPoint, t: number): InkPoint => ({
  x: p.x + (q.x - p.x) * t,
  y: p.y + (q.y - p.y) * t,
  r: p.r + (q.r - p.r) * t,
});

/** Shorter than this a rest is not worth a stroke of its own. */
const CRUMB = 0.3;

/**
 * What stays of a line when a round tip of radius `reach` is drawn from `a` to `b`: `null` when it touched nothing,
 * else the rests in order, none for a line that is gone. The distance to a segment is convex along another segment,
 * so of each piece one stretch at most falls away.
 */
export function cutLine(
  line: readonly InkPoint[],
  a: Point,
  b: Point,
  reach: number,
): InkPoint[][] | null {
  if (!touches(line, a, b, reach)) {
    return null;
  }
  const clear = (q: InkPoint) => pointToSegment(q.x, q.y, a.x, a.y, b.x, b.y) - reach - q.r;
  const rests: InkPoint[][] = [];
  let rest: InkPoint[] = [];
  const close = () => {
    let length = 0;
    for (let i = 1; i < rest.length; i += 1) {
      length += Math.hypot(rest[i].x - rest[i - 1].x, rest[i].y - rest[i - 1].y);
    }
    if (length >= CRUMB) {
      rests.push(rest);
    }
    rest = [];
  };
  if (clear(line[0]) > 0) {
    rest.push(line[0]);
  }
  for (let i = 1; i < line.length; i += 1) {
    const p = line[i - 1];
    const q = line[i];
    let low = 0;
    let high = 1;
    for (let k = 0; k < 24; k += 1) {
      const third = (high - low) / 3;
      if (clear(between(p, q, low + third)) < clear(between(p, q, high - third))) {
        high -= third;
      } else {
        low += third;
      }
    }
    // The search comes close to an end but never quite there, and an end may be the only place that is touched.
    const nearest = [(low + high) / 2, 0, 1].reduce((best, t) =>
      clear(between(p, q, t)) < clear(between(p, q, best)) ? t : best,
    );
    if (clear(between(p, q, nearest)) > 0) {
      rest.push(q);
      continue;
    }
    const edge = (free: number, gone: number) => {
      let f = free;
      let g = gone;
      for (let k = 0; k < 18; k += 1) {
        const middle = (f + g) / 2;
        if (clear(between(p, q, middle)) > 0) {
          f = middle;
        } else {
          g = middle;
        }
      }
      return between(p, q, f);
    };
    if (clear(p) > 0) {
      rest.push(edge(0, nearest));
    }
    close();
    if (clear(q) > 0) {
      rest.push(edge(1, nearest), q);
    }
  }
  close();
  return rests;
}
