import type { InkPoint } from "./curve";

/** The part of `Path2D` an outline needs. */
export interface PathSink {
  moveTo(x: number, y: number): void;
  lineTo(x: number, y: number): void;
  arc(x: number, y: number, r: number, from: number, to: number, counterclockwise?: boolean): void;
  closePath(): void;
}

/** From this turn on two pieces meet in a round joint instead of a mitre. */
const MITRE = Math.cos((30 * Math.PI) / 180);

function dot(sink: PathSink, p: InkPoint): void {
  sink.moveTo(p.x + p.r, p.y);
  sink.arc(p.x, p.y, p.r, 0, Math.PI * 2);
  sink.closePath();
}

/**
 * The outline of a line whose width changes from point to point, to be filled with the non-zero rule. The line is cut
 * wherever its inner edge would fold over, and every piece ends round, so all pieces turn the same way: they
 * cover each other without a hole, and a sharp turn has no gap.
 */
export function outline(sink: PathSink, line: readonly InkPoint[]): void {
  const at: InkPoint[] = [];
  for (const p of line) {
    const last = at[at.length - 1];
    if (last && Math.hypot(p.x - last.x, p.y - last.y) < 1e-3) {
      if (p.r > last.r) {
        at[at.length - 1] = { ...last, r: p.r };
      }
      continue;
    }
    at.push(p);
  }
  if (at.length === 0) {
    return;
  }
  if (at.length === 1) {
    dot(sink, at[0]);
    return;
  }
  const n = at.length;
  const ux: number[] = [];
  const uy: number[] = [];
  const h: number[] = [];
  for (let i = 0; i < n - 1; i += 1) {
    const dx = at[i + 1].x - at[i].x;
    const dy = at[i + 1].y - at[i].y;
    const length = Math.hypot(dx, dy);
    h.push(length);
    ux.push(dx / length);
    uy.push(dy / length);
  }
  /** Whether the pieces before and after point `i` can share one edge. */
  const smooth = (i: number): boolean => {
    const cos = ux[i - 1] * ux[i] + uy[i - 1] * uy[i];
    if (cos < MITRE) {
      return false;
    }
    const tan = Math.sqrt(Math.max(0, (1 - cos) / (1 + cos)));
    return at[i].r * tan < 0.9 * Math.min(h[i - 1], h[i]);
  };
  let start = 0;
  while (start < n - 1) {
    let end = start + 1;
    while (end < n - 1 && smooth(end)) {
      end += 1;
    }
    const left: number[] = [];
    const right: number[] = [];
    for (let i = start; i <= end; i += 1) {
      const a = Math.max(start, i - 1);
      const b = Math.min(end - 1, i);
      let nx = -(uy[a] + uy[b]);
      let ny = ux[a] + ux[b];
      // Half the sum of two unit normals has the length cos(half turn); a mitre needs its inverse.
      const square = (nx * nx + ny * ny) / 4;
      nx /= 2 * square;
      ny /= 2 * square;
      left.push(at[i].x + nx * at[i].r, at[i].y + ny * at[i].r);
      right.push(at[i].x - nx * at[i].r, at[i].y - ny * at[i].r);
    }
    sink.moveTo(left[0], left[1]);
    for (let i = 2; i < left.length; i += 2) {
      sink.lineTo(left[i], left[i + 1]);
    }
    const last = Math.atan2(ux[end - 1], -uy[end - 1]);
    sink.arc(at[end].x, at[end].y, at[end].r, last, last - Math.PI, true);
    for (let i = right.length - 2; i >= 0; i -= 2) {
      sink.lineTo(right[i], right[i + 1]);
    }
    const first = Math.atan2(ux[start], -uy[start]);
    sink.arc(at[start].x, at[start].y, at[start].r, first - Math.PI, first - 2 * Math.PI, true);
    sink.closePath();
    start = end;
  }
}

/** The centre line of an even stroke, to be stroked with round ends and joints. */
export function centreLine(sink: PathSink, line: readonly InkPoint[]): void {
  sink.moveTo(line[0].x, line[0].y);
  for (let i = 1; i < line.length; i += 1) {
    sink.lineTo(line[i].x, line[i].y);
  }
}

export function isDot(line: readonly InkPoint[]): boolean {
  return line.every((p) => p.x === line[0].x && p.y === line[0].y);
}
