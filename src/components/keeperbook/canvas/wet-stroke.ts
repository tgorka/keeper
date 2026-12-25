import type { InkPoint } from "@/lib/keeperbook/ink/curve";
import {
  type InkOptions,
  OPEN_END,
  type Sample,
  SMOOTH_REACH,
  wetLine,
} from "@/lib/keeperbook/ink/finish";
import {
  type Box,
  boxesTouch,
  EMPTY_BOX,
  isEmptyBox,
  unionBox,
} from "@/lib/keeperbook/ink/geometry";
import { type Ctx, drawInk, type InkPath, inkPath } from "./paint";
import type { View } from "./view";

/** Samples in one settled piece. */
const PIECE = 24;

interface Piece {
  readonly ink: InkPath;
  readonly box: Box;
}

function boxOf(line: readonly InkPoint[]): Box {
  let box = EMPTY_BOX;
  for (const { x, y, r } of line) {
    box = unionBox(box, { x0: x - r, y0: y - r, x1: x + r, y1: y + r });
  }
  return box;
}

/**
 * The stroke under the pen. What more samples cannot change is kept in pieces; with each sample only the open end is
 * drawn again, so a long stroke costs no more than a short one. Predicted points are drawn and never kept.
 */
export class WetStroke {
  private pieces: Piece[] = [];
  private settled = 0;
  private drawn: Box = EMPTY_BOX;
  private even = true;

  constructor(
    private readonly ctx: Ctx,
    private readonly view: View,
    private readonly ratio: number,
    private readonly colour: string,
    private readonly options: InkOptions,
  ) {}

  draw(samples: readonly Sample[], predicted: readonly Sample[] = []): void {
    if (samples.length === 0) {
      return;
    }
    this.even = samples[0].p === null;
    let stale = this.drawn;
    while (samples.length - 1 - OPEN_END - this.settled >= PIECE) {
      const line = wetLine(samples, this.options, this.settled, this.settled + PIECE);
      const piece = { ink: inkPath(line, this.even), box: boxOf(line) };
      this.pieces.push(piece);
      this.settled += PIECE;
      stale = unionBox(stale, piece.box);
    }
    // The open end alone: a few samples before it still take part in its smoothing.
    const from = Math.max(0, this.settled - SMOOTH_REACH - 2);
    const end = [...samples.slice(from), ...predicted];
    const line = wetLine(end, this.options, this.settled - from);
    this.drawn = boxOf(line);
    this.repaint(unionBox(stale, this.drawn), inkPath(line, this.even));
  }

  private repaint(stale: Box, end: InkPath): void {
    if (isEmptyBox(stale)) {
      return;
    }
    const ctx = this.ctx;
    const view = this.view;
    const s = view.scale * this.ratio;
    const x0 = Math.floor((stale.x0 - view.x) * s) - 1;
    const y0 = Math.floor((stale.y0 - view.y) * s) - 1;
    const x1 = Math.ceil((stale.x1 - view.x) * s) + 1;
    const y1 = Math.ceil((stale.y1 - view.y) * s) + 1;
    ctx.save();
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.beginPath();
    ctx.rect(x0, y0, x1 - x0, y1 - y0);
    ctx.clip();
    ctx.clearRect(x0, y0, x1 - x0, y1 - y0);
    ctx.setTransform(s, 0, 0, s, -view.x * s, -view.y * s);
    ctx.fillStyle = this.colour;
    ctx.strokeStyle = this.colour;
    const area = {
      x0: x0 / s + view.x,
      y0: y0 / s + view.y,
      x1: x1 / s + view.x,
      y1: y1 / s + view.y,
    };
    for (const piece of this.pieces) {
      if (boxesTouch(piece.box, area)) {
        drawInk(ctx, piece.ink);
      }
    }
    drawInk(ctx, end);
    ctx.restore();
  }
}

export function clearCanvas(canvas: HTMLCanvasElement, ctx: Ctx | null): void {
  ctx?.setTransform(1, 0, 0, 1, 0, 0);
  ctx?.clearRect(0, 0, canvas.width, canvas.height);
}
