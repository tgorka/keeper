import { pressureFactor } from "../wet-ink";
import { curveThrough, type InkPoint, radiusOf } from "./curve";
import { pointToSegment } from "./geometry";

/** One reading of a pointer on the page; `p` is the pressure 0..1, `null` for an even line. */
export interface Sample {
  readonly x: number;
  readonly y: number;
  readonly p: number | null;
}

export interface InkOptions {
  /** Nominal width in page units. */
  readonly width: number;
  /** Screen pixels for one page unit while the stroke was written. */
  readonly scale: number;
}

/** How many samples before and after a sample its smoothed place depends on. */
export const SMOOTH_REACH = 2;
/** Samples at the end of a growing stroke whose curve can still change. */
export const OPEN_END = SMOOTH_REACH + 2;
/** Closest two samples may lie, in screen pixels; anything nearer is the pen standing still. */
const STANDING = 0.05;
const KERNEL = [6, 4, 1];

/** How far saved points may leave the written line, in page units: finer when written enlarged. */
export function thinTolerance(scale: number): number {
  return Math.min(0.3, Math.max(0.05, 0.18 / scale));
}

/** Furthest a drawn curve leaves the chord between two saved points. */
export const SAVED_DEVIATION = 0.3;

/** Adds a sample. A pen that stands still adds no point but may press harder. */
export function pushSample(samples: Sample[], next: Sample, scale: number): boolean {
  const last = samples[samples.length - 1];
  if (last && Math.hypot(next.x - last.x, next.y - last.y) * scale < STANDING) {
    if (next.p !== null && last.p !== null && next.p > last.p) {
      samples[samples.length - 1] = { ...last, p: next.p };
      return true;
    }
    return false;
  }
  samples.push(next);
  return true;
}

/**
 * Sample `i` without the pen's tremble. It moves by less than a pixel, so quick corners and the few samples of a
 * mouse stay where they are, and the ends stay exact.
 */
function smoothed(samples: readonly Sample[], i: number, options: InkOptions): InkPoint {
  const reach = Math.min(SMOOTH_REACH, i, samples.length - 1 - i);
  const own = samples[i];
  let x = 0;
  let y = 0;
  let p = 0;
  let sum = 0;
  for (let k = -reach; k <= reach; k += 1) {
    const weight = KERNEL[Math.abs(k)];
    const s = samples[i + k];
    x += s.x * weight;
    y += s.y * weight;
    p += (s.p ?? 0) * weight;
    sum += weight;
  }
  const dx = x / sum - own.x;
  const dy = y / sum - own.y;
  const moved = Math.hypot(dx, dy);
  const most = 0.75 / options.scale;
  const by = moved > most ? most / moved : 1;
  return {
    x: own.x + dx * by,
    y: own.y + dy * by,
    r: radiusOf(options.width, own.p === null ? null : p / sum),
  };
}

/**
 * The line as it is drawn while the pen writes: smoothed samples `from`..`to` (both included) and the curve through
 * them. The neighbours take part, so a line drawn piece by piece is the line drawn at once.
 */
export function wetLine(
  samples: readonly Sample[],
  options: InkOptions,
  from = 0,
  to = samples.length - 1,
): InkPoint[] {
  const first = Math.max(0, from - 1);
  const last = Math.min(samples.length - 1, to + 1);
  const around: InkPoint[] = [];
  for (let i = first; i <= last; i += 1) {
    around.push(smoothed(samples, i, options));
  }
  const line = curveThrough(around, Number.POSITIVE_INFINITY);
  const begin = from === first ? 0 : line.indexOf(around[from - first]);
  const end = to === last ? line.length : line.indexOf(around[to - first]) + 1;
  return line.slice(begin, end);
}

/** Ramer-Douglas-Peucker over place and width. */
export function thin(line: readonly InkPoint[], tolerance: number): InkPoint[] {
  if (line.length < 3) {
    return line.slice();
  }
  const keep = new Uint8Array(line.length);
  keep[0] = 1;
  keep[line.length - 1] = 1;
  const open: [number, number][] = [[0, line.length - 1]];
  for (let span = open.pop(); span; span = open.pop()) {
    const [from, to] = span;
    const a = line[from];
    const b = line[to];
    const dx = b.x - a.x;
    const dy = b.y - a.y;
    const square = dx * dx + dy * dy;
    let worst = tolerance;
    let at = -1;
    for (let i = from + 1; i < to; i += 1) {
      const q = line[i];
      const t =
        square === 0 ? 0 : Math.min(1, Math.max(0, ((q.x - a.x) * dx + (q.y - a.y) * dy) / square));
      const off = Math.max(
        pointToSegment(q.x, q.y, a.x, a.y, b.x, b.y),
        Math.abs(q.r - a.r - (b.r - a.r) * t),
      );
      if (off > worst) {
        worst = off;
        at = i;
      }
    }
    if (at >= 0) {
      keep[at] = 1;
      open.push([from, at], [at, to]);
    }
  }
  return line.filter((_, i) => keep[i] === 1);
}

/**
 * Thins a line for the curve that will be drawn through what is left: where that curve would leave the written line, the
 * point that was missed most is kept too.
 */
export function thinForCurve(line: readonly InkPoint[], scale: number): InkPoint[] {
  const near = Math.min(0.12, Math.max(0.05, 0.1 / scale));
  let kept = thin(line, thinTolerance(scale));
  for (let round = 0; round < 8; round += 1) {
    const curve = curveThrough(kept, SAVED_DEVIATION);
    const missed = new Set<InkPoint>();
    let i = 0;
    let c = 0;
    for (let k = 1; k < kept.length; k += 1) {
      const from = c;
      while (curve[c] !== kept[k]) {
        c += 1;
      }
      let worst = near;
      let point: InkPoint | null = null;
      for (i += 1; line[i] !== kept[k]; i += 1) {
        const q = line[i];
        let off = Number.POSITIVE_INFINITY;
        for (let j = from + 1; j <= c; j += 1) {
          const a = curve[j - 1];
          const b = curve[j];
          off = Math.min(off, pointToSegment(q.x, q.y, a.x, a.y, b.x, b.y));
        }
        if (off > worst) {
          worst = off;
          point = q;
        }
      }
      if (point) {
        missed.add(point);
      }
    }
    if (missed.size === 0) {
      return kept;
    }
    const all = new Set(kept);
    kept = line.filter((p) => all.has(p) || missed.has(p));
  }
  return kept;
}

export interface FinishedStroke {
  /** Page place of the first point. */
  readonly x: number;
  readonly y: number;
  /** Tenths of a unit from the first point; a dot is the same point twice. */
  readonly points: number[];
  readonly pressure: number[] | null;
}

/** The pressure that gives this radius: the inverse of {@link radiusOf}, whose factor rises evenly. */
function pressureOf(width: number, r: number): number {
  const least = pressureFactor(0);
  return Math.min(1, Math.max(0, ((2 * r) / width - least) / (pressureFactor(1) - least)));
}

const tenth = (value: number) => Math.round(value * 10) / 10;

/** Pen up: the same line as {@link wetLine} over all samples, thinned and in whole tenths. */
export function finishStroke(
  samples: readonly Sample[],
  options: InkOptions,
): FinishedStroke | null {
  if (samples.length === 0) {
    return null;
  }
  const even = samples[0].p === null;
  const line = thinForCurve(wetLine(samples, options), options.scale);
  const x = tenth(line[0].x);
  const y = tenth(line[0].y);
  const points: number[] = [];
  const pressure: number[] = [];
  for (const q of line) {
    // `+ 0`: no negative zero.
    const px = Math.round((q.x - x) * 10) + 0;
    const py = Math.round((q.y - y) * 10) + 0;
    const n = points.length;
    if (n > 0 && points[n - 2] === px && points[n - 1] === py) {
      const own = pressure.length - 1;
      pressure[own] = Math.max(pressure[own], pressureOf(options.width, q.r));
      continue;
    }
    points.push(px, py);
    pressure.push(pressureOf(options.width, q.r));
  }
  if (points.length === 2) {
    points.push(points[0], points[1]);
    pressure.push(pressure[0]);
  }
  return { x, y, points, pressure: even ? null : pressure };
}
