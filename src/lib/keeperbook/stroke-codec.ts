/**
 * Strokes as text (KB/AD-4): whole tenths of a unit, relative, and one character of pressure for each
 * point. Points here are always a flat list `x0, y0, x1, y1, ...` in tenths of a page unit.
 */

const PRESSURE_DIGITS = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
const PRESSURE_TOP = PRESSURE_DIGITS.length - 1;
const PRESSURE_VALUE = new Map([...PRESSURE_DIGITS].map((digit, i) => [digit, i / PRESSURE_TOP]));
/** What a point weighs when its pressure is missing: the middle, as for a mouse. */
const PRESSURE_UNKNOWN = 0.5;

/** A merge can run two numbers together. No single step of a real stroke has more digits. */
const MAX_STEP_DIGITS = 5;

/** Thinning that is not visible at reading size, in page units (research-ink-apps, section 5). */
export const THIN_TOLERANCE = 0.2;
/** Pressure may differ from the straight course between two kept points by this much. */
const PRESSURE_TOLERANCE = 0.08;

export function encodePressure(pressure: readonly number[]): string {
  let out = "";
  for (const value of pressure) {
    const known = Number.isFinite(value) ? Math.min(1, Math.max(0, value)) : PRESSURE_UNKNOWN;
    out += PRESSURE_DIGITS[Math.round(known * PRESSURE_TOP)];
  }
  return out;
}

/** Exactly `count` values: a merge can leave a digit too many or too few. */
export function decodePressure(text: string, count: number): number[] {
  const out: number[] = [];
  for (let i = 0; i < count; i += 1) {
    out.push(PRESSURE_VALUE.get(text[i]) ?? out[i - 1] ?? PRESSURE_UNKNOWN);
  }
  return out;
}

/** `m4 2 12 8 9-3`: one relative move, then relative lines. A single point ends in `h0`: a dot. */
export function encodePath(points: readonly number[]): string {
  let out = "m";
  let lastX = 0;
  let lastY = 0;
  for (let i = 0; i + 1 < points.length; i += 2) {
    const dx = points[i] - lastX;
    const dy = points[i + 1] - lastY;
    out += i > 0 && dx >= 0 ? ` ${dx}` : dx;
    out += dy >= 0 ? ` ${dy}` : dy;
    lastX = points[i];
    lastY = points[i + 1];
  }
  return points.length === 2 ? `${out}h0` : out;
}

/** Reads what {@link encodePath} wrote, and what a merge made of it. `null` without one point. */
export function decodePath(path: string): number[] | null {
  const points: number[] = [];
  let x = 0;
  let y = 0;
  let stepX: number | null = null;
  const end = path.endsWith("h0") ? path.length - 2 : path.length;
  let i = 0;
  while (i < end) {
    let code = path.charCodeAt(i);
    const negative = code === 45;
    if (negative) {
      i += 1;
      code = path.charCodeAt(i);
    }
    if (i >= end || code < 48 || code > 57) {
      if (!negative) i += 1;
      continue;
    }
    let value = 0;
    let digits = 0;
    while (i < end && code >= 48 && code <= 57) {
      if (digits < MAX_STEP_DIGITS) value = value * 10 + code - 48;
      digits += 1;
      i += 1;
      code = path.charCodeAt(i);
    }
    if (negative) value = -value;
    if (stepX === null) {
      stepX = value;
    } else {
      x += stepX;
      y += value;
      points.push(x, y);
      stepX = null;
    }
  }
  return points.length === 0 ? null : points;
}

export interface ThinStroke {
  /** Whole tenths of a unit. */
  readonly points: number[];
  readonly pressure: number[] | null;
}

/** One light pass over the inner points; none moves further than `limit`, so corners stay corners. */
function smooth(values: readonly number[], limit: number): number[] {
  const out = values.slice();
  for (let i = 2; i + 3 < values.length; i += 2) {
    const dx = (values[i - 2] - 2 * values[i] + values[i + 2]) / 4;
    const dy = (values[i - 1] - 2 * values[i + 1] + values[i + 3]) / 4;
    const far = Math.hypot(dx, dy);
    const share = far > limit ? limit / far : 1;
    out[i] += dx * share;
    out[i + 1] += dy * share;
  }
  return out;
}

/**
 * Takes the tremble out of a stroke and drops the points a straight line stands for (Ramer, Douglas and
 * Peucker, on place and pressure at once). First smooth, then thin: the other way round the shape would depend on
 * how many points were kept. No kept line is further than about twice `tolerance` from the pen's own way.
 *
 * `points` are tenths of a unit and may be fractions; `tolerance` is in page units.
 */
export function smoothAndThin(
  points: readonly number[],
  pressure: readonly number[] | null,
  tolerance: number = THIN_TOLERANCE,
): ThinStroke {
  const count = Math.floor(points.length / 2);
  const far = Math.max(tolerance * 10, 0.01);
  const path = smooth(points.slice(0, count * 2), far);
  const force = pressure === null ? null : path.slice(0, count).map((_, i) => pressure[i] ?? 0.5);
  const keep = new Uint8Array(count);
  if (count > 0) {
    keep[0] = 1;
    keep[count - 1] = 1;
  }
  const open: number[] = count > 2 ? [0, count - 1] : [];
  while (open.length > 0) {
    const last = open.pop() ?? 0;
    const first = open.pop() ?? 0;
    const ax = path[first * 2];
    const ay = path[first * 2 + 1];
    const bx = path[last * 2] - ax;
    const by = path[last * 2 + 1] - ay;
    const length = bx * bx + by * by;
    let worst = 1;
    let at = -1;
    for (let i = first + 1; i < last; i += 1) {
      const px = path[i * 2] - ax;
      const py = path[i * 2 + 1] - ay;
      const t = length === 0 ? 0 : Math.min(1, Math.max(0, (px * bx + py * by) / length));
      let error = Math.hypot(px - t * bx, py - t * by) / far;
      if (force !== null) {
        const course = force[first] + t * (force[last] - force[first]);
        error = Math.max(error, Math.abs(force[i] - course) / PRESSURE_TOLERANCE);
      }
      if (error > worst) {
        worst = error;
        at = i;
      }
    }
    if (at > 0) {
      keep[at] = 1;
      if (at - first > 1) open.push(first, at);
      if (last - at > 1) open.push(at, last);
    }
  }
  const outPoints: number[] = [];
  const outPressure: number[] = [];
  for (let i = 0; i < count; i += 1) {
    if (keep[i] === 0) continue;
    const x = Math.round(path[i * 2]);
    const y = Math.round(path[i * 2 + 1]);
    const end = outPoints.length;
    // Rounding can put two points on one spot; the stroke needs it once.
    if (end > 0 && i < count - 1 && outPoints[end - 2] === x && outPoints[end - 1] === y) continue;
    outPoints.push(x, y);
    outPressure.push(force === null ? 0 : Math.min(1, Math.max(0, force[i])));
  }
  return { points: outPoints, pressure: force === null ? null : outPressure };
}
