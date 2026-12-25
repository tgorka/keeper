import { pressureFactor } from "../wet-ink";
import type { Point } from "./geometry";

/** A point of a centre line with half the width the line has there. */
export interface InkPoint extends Point {
  readonly r: number;
}

/** From this turn on a point is a corner and stays one. */
const CORNER = Math.cos((75 * Math.PI) / 180);
/** A drawn curve is cut so finely that no step turns by more than about this. */
const STEP_TURN = 0.18;
const MOST_STEPS = 12;

/** An even line (`null`) has the nominal width, which is what the factor gives for 0.5. */
export function radiusOf(width: number, pressure: number | null): number {
  return (width / 2) * (pressure === null ? 1 : pressureFactor(pressure));
}

/**
 * The smooth line through the given points: chordal Catmull-Rom, straight into corners. `maxDeviation`
 * bounds how far the curve may leave the chord between two points. Saved points were thinned with a known
 * tolerance, so the line they stand for is never further from the chord than that; without the bound a long
 * straight piece would be bent by a short one beside it.
 */
export function curveThrough(points: readonly InkPoint[], maxDeviation: number): InkPoint[] {
  const n = points.length;
  if (n < 3) {
    return points.slice();
  }
  const ux = new Float64Array(n - 1);
  const uy = new Float64Array(n - 1);
  const length = new Float64Array(n - 1);
  for (let i = 0; i < n - 1; i += 1) {
    const dx = points[i + 1].x - points[i].x;
    const dy = points[i + 1].y - points[i].y;
    const h = Math.hypot(dx, dy);
    length[i] = h;
    ux[i] = h === 0 ? 0 : dx / h;
    uy[i] = h === 0 ? 0 : dy / h;
  }
  /** Slope of the curve at point `i`, seen from segment `from`; the segment's own at corners and ends. */
  const slopeAt = (i: number, from: number): readonly [number, number] => {
    if (i === 0 || i === n - 1) {
      return [ux[from], uy[from]];
    }
    const a = i - 1;
    const cos = ux[a] * ux[i] + uy[a] * uy[i];
    if (cos < CORNER || length[a] === 0 || length[i] === 0) {
      return [ux[from], uy[from]];
    }
    const wa = length[i] / (length[a] + length[i]);
    return [ux[a] * wa + ux[i] * (1 - wa), uy[a] * wa + uy[i] * (1 - wa)];
  };
  const out: InkPoint[] = [points[0]];
  for (let i = 0; i < n - 1; i += 1) {
    const p = points[i];
    const q = points[i + 1];
    const h = length[i];
    if (h === 0) {
      out.push(q);
      continue;
    }
    // A cubic with these end slopes leaves its chord by at most 4/27 of h times the slope across it.
    const most = Math.min(0.5, maxDeviation / (0.1481 * h));
    const across = (m: readonly [number, number]) =>
      Math.max(-most, Math.min(most, m[1] * ux[i] - m[0] * uy[i]));
    const s = across(slopeAt(i, i));
    const e = across(slopeAt(i + 1, i));
    const steps = Math.min(MOST_STEPS, Math.ceil((Math.abs(s) + Math.abs(e)) / STEP_TURN));
    for (let k = 1; k < steps; k += 1) {
      const t = k / steps;
      const off = h * (s * t * (1 - t) * (1 - t) - e * t * t * (1 - t));
      out.push({
        x: p.x + ux[i] * h * t - uy[i] * off,
        y: p.y + uy[i] * h * t + ux[i] * off,
        r: p.r + (q.r - p.r) * t,
      });
    }
    out.push(q);
  }
  return out;
}
