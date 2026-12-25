import type { InkPoint } from "@/lib/keeperbook/ink/curve";
import { centreLine, isDot, outline } from "@/lib/keeperbook/ink/outline";
import { type StrokeShape, strokeShape } from "@/lib/keeperbook/ink/stroke-shape";
import type { StrokeElement } from "@/lib/keeperbook/types";

export type Ctx = CanvasRenderingContext2D;

/** A line ready to be drawn: filled as an outline, or stroked along its middle. */
export interface InkPath {
  readonly path: Path2D;
  /** Width to stroke with, `null` to fill. */
  readonly strokeWidth: number | null;
}

export function inkPath(line: readonly InkPoint[], even: boolean): InkPath {
  const path = new Path2D();
  if (even && line.length > 1 && !isDot(line)) {
    centreLine(path, line);
    return { path, strokeWidth: line[0].r * 2 };
  }
  outline(path, line);
  return { path, strokeWidth: null };
}

export function drawInk(ctx: Ctx, ink: InkPath): void {
  if (ink.strokeWidth === null) {
    ctx.fill(ink.path);
    return;
  }
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  ctx.lineWidth = ink.strokeWidth;
  ctx.stroke(ink.path);
}

const paths = new WeakMap<StrokeShape, InkPath>();

/** Draws a saved stroke; the context stands at the stroke's own `x`/`y`, in page units. */
export function drawStroke(ctx: Ctx, stroke: StrokeElement, colour: string): void {
  const shape = strokeShape(stroke);
  let ink = paths.get(shape);
  if (!ink) {
    ink = inkPath(shape.line, shape.even);
    paths.set(shape, ink);
  }
  ctx.fillStyle = colour;
  ctx.strokeStyle = colour;
  drawInk(ctx, ink);
}
