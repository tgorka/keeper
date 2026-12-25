import type { InkPoint } from "./curve";
import { thin } from "./finish";
import { boxOfPoints, type Point, pointToSegment } from "./geometry";

export type ShapeName = "line" | "rectangle" | "ellipse" | "triangle" | "arrow";

export interface RecognisedShape {
  readonly name: ShapeName;
  readonly points: readonly Point[];
}

/** Travel below which nothing is recognised, in screen pixels. */
const LEAST_TRAVEL = 44;
/** A line stays this close to its chord, in screen pixels. */
const LINE_SLACK = 8;
/** Shorter side of a closed shape, in screen pixels. */
const LEAST_SIDE = 20;

function corners(points: readonly Point[], tolerance: number): Point[] {
  const line: InkPoint[] = points.map((p) => ({ x: p.x, y: p.y, r: 0 }));
  return thin(line, tolerance);
}

function straight(points: readonly Point[], slack: number): boolean {
  const a = points[0];
  const b = points[points.length - 1];
  return points.every((p) => pointToSegment(p.x, p.y, a.x, a.y, b.x, b.y) <= slack);
}

const distance = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y);

/** Points at even steps, so that a slow corner counts no more than a quick side. */
function evenly(points: readonly Point[], count: number): Point[] {
  let total = 0;
  for (let i = 1; i < points.length; i += 1) {
    total += distance(points[i - 1], points[i]);
  }
  const step = total / count;
  const out: Point[] = [points[0]];
  let left = step;
  for (let i = 1; i < points.length; i += 1) {
    const a = points[i - 1];
    const b = points[i];
    const length = distance(a, b);
    let at = left;
    while (at <= length && length > 0) {
      out.push({ x: a.x + ((b.x - a.x) * at) / length, y: a.y + ((b.y - a.y) * at) / length });
      at += step;
    }
    left = at - length;
  }
  return out;
}

/** A shaft and, drawn on without lifting, both sides of a head. */
function arrow(points: readonly Point[], scale: number): RecognisedShape | null {
  const start = points[0];
  let tipAt = 0;
  for (let i = 1; i < points.length; i += 1) {
    if (distance(points[i], start) > distance(points[tipAt], start)) {
      tipAt = i;
    }
  }
  const tip = points[tipAt];
  const shaft = distance(start, tip);
  if (shaft * scale < LEAST_TRAVEL || !straight(points.slice(0, tipAt + 1), shaft * 0.08)) {
    return null;
  }
  const ux = (tip.x - start.x) / shaft;
  const uy = (tip.y - start.y) / shaft;
  let up: Point | null = null;
  let down: Point | null = null;
  let upBy = 0;
  let downBy = 0;
  for (const p of points.slice(tipAt)) {
    const back = (tip.x - p.x) * ux + (tip.y - p.y) * uy;
    const off = (p.y - tip.y) * ux - (p.x - tip.x) * uy;
    if (back > shaft * 0.6 || Math.abs(off) > shaft * 0.5) {
      return null;
    }
    if (off > upBy) {
      upBy = off;
      up = p;
    }
    if (-off > downBy) {
      downBy = -off;
      down = p;
    }
  }
  const least = Math.max(5 / scale, shaft * 0.05);
  if (!up || !down || upBy < least || downBy < least) {
    return null;
  }
  const size = Math.min(
    shaft * 0.45,
    Math.max(10 / scale, (distance(up, tip) + distance(down, tip)) / 2),
  );
  const wing = (way: number): Point => {
    const angle = Math.atan2(-uy, -ux) + way * 0.5;
    return { x: tip.x + Math.cos(angle) * size, y: tip.y + Math.sin(angle) * size };
  };
  return { name: "arrow", points: [start, tip, wing(1), tip, wing(-1)] };
}

/** Whether the loop goes around its middle once, without turning back. */
function oneLoop(points: readonly Point[], cx: number, cy: number): boolean {
  let turned = 0;
  let most = 0;
  let least = 0;
  for (let i = 1; i < points.length; i += 1) {
    let step =
      Math.atan2(points[i].y - cy, points[i].x - cx) -
      Math.atan2(points[i - 1].y - cy, points[i - 1].x - cx);
    if (step > Math.PI) {
      step -= 2 * Math.PI;
    } else if (step < -Math.PI) {
      step += 2 * Math.PI;
    }
    turned += step;
    most = Math.max(most, turned);
    least = Math.min(least, turned);
  }
  const whole = Math.abs(turned);
  return whole > 1.6 * Math.PI && whole < 2.5 * Math.PI && most - least < whole + 0.4;
}

function triangle(points: readonly Point[], size: number): RecognisedShape | null {
  const found = corners(points, size * 0.09);
  // Start and end are the same corner, or lie on one side when the hand began in its middle.
  const ring = found.slice(0, -1);
  const kept = ring.filter((p, i) => {
    const before = ring[(i + ring.length - 1) % ring.length];
    const after = ring[(i + 1) % ring.length];
    return (
      ring.length <= 3 ||
      pointToSegment(p.x, p.y, before.x, before.y, after.x, after.y) > size * 0.09
    );
  });
  if (kept.length !== 3) {
    return null;
  }
  const [a, b, c] = kept;
  const area = Math.abs((b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y)) / 2;
  const near = points.filter(
    (p) =>
      Math.min(
        pointToSegment(p.x, p.y, a.x, a.y, b.x, b.y),
        pointToSegment(p.x, p.y, b.x, b.y, c.x, c.y),
        pointToSegment(p.x, p.y, c.x, c.y, a.x, a.y),
      ) <
      size * 0.08,
  ).length;
  if (area < size * size * 0.12 || near < points.length * 0.92) {
    return null;
  }
  return { name: "triangle", points: [a, b, c, a] };
}

/**
 * The shape a hand most likely meant, or `null`: a wrong guess is worse than none, so whatever is not clear stays as it
 * was written.
 */
export function recognise(samples: readonly Point[], scale: number): RecognisedShape | null {
  if (samples.length < 3) {
    return null;
  }
  const box = boxOfPoints(samples);
  const w = box.x1 - box.x0;
  const h = box.y1 - box.y0;
  const size = Math.max(w, h);
  if (Math.hypot(w, h) * scale < LEAST_TRAVEL) {
    return null;
  }
  const start = samples[0];
  const end = samples[samples.length - 1];
  const chord = distance(start, end);
  if (chord > 0.88 * Math.hypot(w, h) && straight(samples, LINE_SLACK / scale)) {
    return { name: "line", points: [start, end] };
  }
  const points = evenly(samples, 96);
  if (chord > 0.25 * size) {
    return arrow(points, scale);
  }
  const short = Math.min(w, h);
  if (short * scale < LEAST_SIDE) {
    return arrow(points, scale);
  }
  const cx = (box.x0 + box.x1) / 2;
  const cy = (box.y0 + box.y1) / 2;
  if (!oneLoop(points, cx, cy)) {
    return arrow(points, scale);
  }
  const atEdge = points.filter(
    (p) => Math.min(p.x - box.x0, box.x1 - p.x, p.y - box.y0, box.y1 - p.y) < short * 0.09,
  ).length;
  if (atEdge >= points.length * 0.88) {
    return {
      name: "rectangle",
      points: [
        { x: box.x0, y: box.y0 },
        { x: box.x1, y: box.y0 },
        { x: box.x1, y: box.y1 },
        { x: box.x0, y: box.y1 },
        { x: box.x0, y: box.y0 },
      ],
    };
  }
  const three = triangle(points, size);
  if (three) {
    return three;
  }
  const round = points.filter((p) => {
    const d = Math.hypot((p.x - cx) / (w / 2), (p.y - cy) / (h / 2));
    return d > 0.8 && d < 1.2;
  }).length;
  if (round < points.length * 0.9) {
    return null;
  }
  return {
    name: "ellipse",
    points: Array.from({ length: 49 }, (_, i) => ({
      x: cx + (w / 2) * Math.cos((i * Math.PI) / 24),
      y: cy + (h / 2) * Math.sin((i * Math.PI) / 24),
    })),
  };
}
