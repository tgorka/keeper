import type { InkPoint } from "@/lib/keeperbook/ink/curve";
import {
  finishStroke,
  type InkOptions,
  pushSample,
  type Sample,
} from "@/lib/keeperbook/ink/finish";
import {
  type Box,
  boxHolds,
  boxOfPoints,
  EMPTY_BOX,
  growBox,
  inPolygon,
  type Point,
  unionBox,
} from "@/lib/keeperbook/ink/geometry";
import { cutLine, touches } from "@/lib/keeperbook/ink/hit";
import { newElementId } from "@/lib/keeperbook/ink/id";
import { type RecognisedShape, recognise } from "@/lib/keeperbook/ink/recognise";
import { strokeShape } from "@/lib/keeperbook/ink/stroke-shape";
import type { PenPreset, SurfaceGesture } from "@/lib/keeperbook/tools";
import { BAND_HEIGHT, type PageOp, type StrokeElement } from "@/lib/keeperbook/types";
import { pressureFactor } from "@/lib/keeperbook/wet-ink";
import type { PlacedStroke } from "./ink-layer";
import { tenth } from "./layout";
import { type Ctx, drawInk, inkPath } from "./paint";
import { crossing, freeAbove, nearestCut, type Placed, type RoomState, roomLabel } from "./room";
import {
  type Corner,
  cornersOf,
  frameOf,
  heldScale,
  heldStep,
  type LooseElement,
  moved,
  scaled,
  settle,
} from "./selection-ops";
import type { ActiveGesture, Stage } from "./stage";
import { WetStroke } from "./wet-stroke";

/** A reading of a pointer in pixels of the surface; `p` is `null` where there is no pressure. */
export interface Reading {
  readonly x: number;
  readonly y: number;
  readonly p: number | null;
}

/** What one pointer does from down to up. */
export interface PointerGesture {
  readonly kind: SurfaceGesture;
  /** All readings since the last call, none left out, and where the browser expects the pointer next. */
  move(readings: readonly Reading[], predicted: readonly Reading[]): void;
  /** The pointer went up, or was taken away: what was done counts. */
  finish(): void;
  /** As if it had never begun. */
  drop(): void;
}

const RISE = pressureFactor(1) - pressureFactor(0);
const HOLD_MS = 480;
/** After this long without a word from the pen, a predicted point was wrong. */
const PREDICTED_MS = 40;
/** A hand holding still trembles no more than this. */
const HOLD_SLACK = 4;
const HOLD_RESUME = 8;
/** Under this travel, in pixels, a press is a tap. */
export const TAP_TRAVEL = 6;

/** Shared bookkeeping: the stage knows of the gesture from its first to its last moment. */
abstract class Base implements PointerGesture {
  protected readonly active: ActiveGesture;

  constructor(
    protected readonly stage: Stage,
    readonly kind: SurfaceGesture,
    more: Omit<ActiveGesture, "kind"> = {},
  ) {
    this.active = { kind, ...more };
  }

  protected begin(): void {
    this.stage.begin(this.active);
  }

  protected end(): void {
    this.stage.end(this.active);
  }

  abstract move(readings: readonly Reading[], predicted: readonly Reading[]): void;
  abstract finish(): void;
  abstract drop(): void;
}

/** Writing with the pen or the highlighter. */
export class StrokeGesture extends Base {
  private readonly samples: Sample[] = [];
  private readonly wet: WetStroke | null;
  private readonly start: { readonly x: number; readonly y: number; readonly scale: number };
  private readonly options: InkOptions;
  private shape: RecognisedShape | null = null;
  private holdTimer = 0;
  private predictedTimer = 0;
  /** The pen as it was when the stroke began. */
  private readonly preset: PenPreset;
  private holdAt: Reading;

  constructor(
    stage: Stage,
    first: Reading,
    private readonly marker: boolean,
    /** A native layer is there and may have drawn: it is told when the ink is dry. */
    private readonly native: boolean,
    /** It draws this stroke for certain, so the page does not. */
    drawing: boolean,
  ) {
    super(stage, "stroke", {
      // The band of the first touch is the stroke's: it stays where it is, whatever comes in between (KB/AD-17).
      at: () => this.pageY(this.samples[0]?.y ?? 0),
      paint: (ctx) => this.paintShape(ctx),
    });
    const { tools } = stage.input;
    const preset = marker ? tools.marker : tools.pen;
    this.preset = preset;
    this.start = stage.view;
    this.options = { width: preset.width, scale: stage.view.scale };
    this.holdAt = first;
    const ctx = drawing ? null : stage.openWet(marker);
    this.wet = ctx
      ? new WetStroke(ctx, stage.view, stage.ratio, stage.colour(preset.ink), this.options)
      : null;
    this.begin();
    stage.input.onWriting?.(true);
    this.move([first], []);
  }

  /**
   * Samples are counted from the view the stroke began in, so ink under the pen never moves on the screen, whatever
   * others do to the page meanwhile.
   */
  private sample(reading: Reading): Sample {
    const width = this.stage.doc.meta.width;
    const x = this.start.x + reading.x / this.start.scale;
    const y = this.start.y + reading.y / this.start.scale;
    // A pen that lifts says 0: the place counts then, not the press.
    const p =
      reading.p || (reading.p === null ? null : (this.samples[this.samples.length - 1]?.p ?? 0));
    return { x: Math.max(0, Math.min(width, x)), y: Math.max(0, y), p };
  }

  private pageY(y: number): number {
    return y + this.stage.view.y - this.start.y;
  }

  move(readings: readonly Reading[], predicted: readonly Reading[]): void {
    const last = readings[readings.length - 1];
    if (!last) {
      return;
    }
    const away = Math.hypot(last.x - this.holdAt.x, last.y - this.holdAt.y);
    if (this.shape) {
      // The recognised shape stays until the hand clearly goes on.
      if (away < HOLD_RESUME) {
        return;
      }
      this.shape = null;
      this.stage.dom.wet.style.visibility = "";
      this.stage.redrawOverlay();
    }
    for (const reading of readings) {
      pushSample(this.samples, this.sample(reading), this.start.scale);
    }
    this.wet?.draw(
      this.samples,
      predicted.map((r) => this.sample(r)),
    );
    window.clearTimeout(this.predictedTimer);
    if (predicted.length > 0) {
      this.predictedTimer = window.setTimeout(() => this.wet?.draw(this.samples), PREDICTED_MS);
    }
    if (away >= HOLD_SLACK || this.holdTimer === 0) {
      this.holdAt = last;
      this.watchHold();
    }
  }

  private watchHold(): void {
    window.clearTimeout(this.holdTimer);
    if (this.marker || !this.stage.input.tools.shapeHold) {
      return;
    }
    this.holdTimer = window.setTimeout(() => {
      this.shape = recognise(this.samples, this.start.scale);
      if (this.shape) {
        this.stage.dom.wet.style.visibility = "hidden";
        this.stage.redrawOverlay();
      }
    }, HOLD_MS);
  }

  private paintShape(ctx: Ctx): void {
    if (!this.shape) {
      return;
    }
    const dx = this.stage.view.x - this.start.x;
    const dy = this.stage.view.y - this.start.y;
    const r = this.preset.width / 2;
    const line: InkPoint[] = this.shape.points.map((p) => ({ x: p.x + dx, y: p.y + dy, r }));
    ctx.strokeStyle = this.stage.colour(this.preset.ink);
    ctx.fillStyle = ctx.strokeStyle;
    drawInk(ctx, inkPath(line, true));
  }

  private close(): void {
    window.clearTimeout(this.holdTimer);
    window.clearTimeout(this.predictedTimer);
    this.stage.dom.wet.style.visibility = "";
    this.end();
    this.stage.input.onWriting?.(false);
  }

  finish(): void {
    const { stage, shape } = this;
    const preset = this.preset;
    const done = finishStroke(this.samples, this.options);
    // Before the gesture ends: a turned device or another paper waits for that, and would move the page under the ink.
    const dx = stage.view.x - this.start.x;
    const dy = stage.view.y - this.start.y;
    this.close();
    if (!done) {
      stage.closeWet(this.native);
      return;
    }
    const element: StrokeElement = {
      type: "stroke",
      id: newElementId(),
      rev: 1,
      band: "",
      x: tenth(done.x + dx),
      y: 0,
      kind: this.marker ? "marker" : "pen",
      ink: preset.ink,
      width: preset.width,
      points: done.points,
      pressure: this.marker ? null : done.pressure,
    };
    try {
      const put = stage.put([{ element, y: done.y + dy }], "add", true);
      const added = put?.elements[0];
      if (shape && added?.type === "stroke") {
        // An act of its own: the first undo gives the stroke back as it was written (design §2).
        stage.put([asShape(added, shape, dx, dy)], "replace", true);
      }
      if (put && !put.kept) {
        stage.input.onTouch?.(element.id);
      }
      const box = stage.boxOf(element.id);
      if (box) {
        stage.followAfter(box.y1);
      }
      stage.flushNow();
    } finally {
      // Under a shape the written line must not show again.
      stage.closeWet(this.native, shape !== null);
    }
  }

  drop(): void {
    this.close();
    this.stage.closeWet(this.native);
  }
}

/** The recognised shape in place of the stroke, under the same id. */
function asShape(
  stroke: StrokeElement,
  shape: RecognisedShape,
  dx: number,
  dy: number,
): LooseElement {
  const x = tenth(shape.points[0].x + dx);
  const y = tenth(shape.points[0].y + dy);
  return {
    element: {
      ...stroke,
      kind: "shape",
      x,
      pressure: null,
      points: shape.points.flatMap((p) => [
        Math.round((p.x + dx - x) * 10) + 0,
        Math.round((p.y + dy - y) * 10) + 0,
      ]),
    },
    y,
  };
}

/** Rubbing out: whole strokes, parts of them, or highlights. One drag is one act. */
export class EraseGesture extends Base {
  private last: Point;
  private readonly gone = new Map<string, StrokeElement>();

  constructor(stage: Stage, first: Reading) {
    super(stage, "erase", {
      paint: (ctx, px) => this.paint(ctx, px),
      // A stroke somebody changed meanwhile is theirs again.
      changed: (touched) => {
        for (const [id, stroke] of this.gone) {
          if ((touched === null || touched.has(id)) && stage.doc.elements.get(id) !== stroke) {
            this.gone.delete(id);
            stage.clearRest(id);
          }
        }
      },
    });
    this.last = stage.toPage(first.x, first.y);
    this.begin();
    this.move([first]);
  }

  private get radius(): number {
    return this.stage.input.tools.eraser.width / 2 / this.stage.view.scale;
  }

  move(readings: readonly Reading[]): void {
    for (const reading of readings) {
      const next = this.stage.toPage(reading.x, reading.y);
      this.rub(this.last, next);
      this.last = next;
    }
    this.stage.redrawOverlay();
  }

  private rub(from: Point, to: Point): void {
    const { stage, radius } = this;
    const { mode } = stage.input.tools.eraser;
    for (const id of stage.strokes.query(growBox(boxOfPoints([from, to]), radius))) {
      const stroke = stage.doc.elements.get(id);
      if (stroke?.type !== "stroke" || (mode === "mark" && stroke.kind !== "marker")) {
        continue;
      }
      const top = stage.layout.top(stroke.band) + stroke.y;
      const box = stage.strokes.box(id) ?? EMPTY_BOX;
      if (mode !== "part") {
        const at = (p: Point) => ({ x: p.x - stroke.x, y: p.y - top });
        if (!this.gone.has(id) && touches(strokeShape(stroke).line, at(from), at(to), radius)) {
          this.gone.set(id, stroke);
          stage.setRests(id, [], box);
        }
        continue;
      }
      const parts = stage.restsOf(id) ?? [{ stroke, x: stroke.x, y: top, box }];
      const rests = parts.flatMap((part) => this.cut(part, from, to) ?? [part]);
      if (rests.length !== parts.length || rests.some((rest, i) => rest !== parts[i])) {
        this.gone.set(id, stroke);
        stage.setRests(id, rests, box);
      }
    }
  }

  private cut(part: PlacedStroke, from: Point, to: Point): PlacedStroke[] | null {
    const { stroke, x, y } = part;
    const at = (p: Point) => ({ x: p.x - x, y: p.y - y });
    const rests = cutLine(strokeShape(stroke).points, at(from), at(to), this.radius);
    return rests?.map((rest) => restOf(stroke, rest, x, y)) ?? null;
  }

  private paint(ctx: Ctx, px: number): void {
    ctx.strokeStyle = this.stage.colour("blue");
    ctx.lineWidth = 1.5 * px;
    ctx.beginPath();
    ctx.arc(this.last.x, this.last.y, this.radius, 0, Math.PI * 2);
    ctx.stroke();
  }

  finish(): void {
    const { stage } = this;
    this.end();
    const ops: PageOp[] = [];
    if (this.gone.size > 0) {
      ops.push({ kind: "remove", ids: [...this.gone.keys()] });
      const rests = [...this.gone.keys()].flatMap((id) => stage.restsOf(id) ?? []);
      if (rests.length > 0) {
        ops.push({
          kind: "add",
          elements: rests.map(({ stroke, x, y }) =>
            settle(stage.layout, { ...stroke, id: newElementId(), rev: 1, x }, y),
          ),
        });
      }
    }
    stage.clearRests();
    if (ops.length > 0 && stage.apply(ops) !== null) {
      stage.input.onTouch?.(null);
    }
  }

  drop(): void {
    this.end();
    this.stage.clearRests();
  }
}

/** What is left of a stroke, as a stroke that begins at its own first point. */
function restOf(
  stroke: StrokeElement,
  rest: readonly InkPoint[],
  x: number,
  y: number,
): PlacedStroke {
  const ox = tenth(rest[0].x + x);
  const oy = tenth(rest[0].y + y);
  // Pressure rises evenly with the width, so it is read back from it.
  const factor = (r: number) => (2 * r) / stroke.width;
  const part: StrokeElement = {
    ...stroke,
    points: rest.flatMap((p) => [
      Math.round((p.x + x - ox) * 10) + 0,
      Math.round((p.y + y - oy) * 10) + 0,
    ]),
    pressure:
      stroke.pressure === null
        ? null
        : rest.map((p) => Math.min(1, Math.max(0, (factor(p.r) - pressureFactor(0)) / RISE))),
  };
  const own = strokeShape(part).box;
  return {
    stroke: part,
    x: ox,
    y: oy,
    box: { x0: own.x0 + ox, y0: own.y0 + oy, x1: own.x1 + ox, y1: own.y1 + oy },
  };
}

/** Topmost thing under a place of the page. */
export function hitAt(stage: Stage, x: number, y: number): string | null {
  const reach = TAP_TRAVEL / stage.view.scale;
  const near = { x0: x - reach, y0: y - reach, x1: x + reach, y1: y + reach };
  let best: { id: string; rank: number; place: number } | null = null;
  for (const id of stage.strokes.query(near)) {
    const stroke = stage.doc.elements.get(id);
    if (stroke?.type !== "stroke") {
      continue;
    }
    const at = { x: x - stroke.x, y: y - stage.layout.top(stroke.band) - stroke.y };
    if (!touches(strokeShape(stroke).line, at, at, reach)) {
      continue;
    }
    const rank = stroke.kind === "marker" ? 0 : 2;
    const place = stage.layout.place(id);
    if (!best || rank > best.rank || (rank === best.rank && place > best.place)) {
      best = { id, rank, place };
    }
  }
  if (best?.rank === 2) {
    return best.id;
  }
  for (const { element, box } of stage.others().reverse()) {
    if (boxHolds(box, x, y)) {
      return element.id;
    }
  }
  return best?.id ?? null;
}

/** A loop around things, or a tap on one. */
export class LassoGesture extends Base {
  private readonly loop: Point[];

  constructor(
    stage: Stage,
    first: Reading,
    private readonly add: boolean,
  ) {
    super(stage, "lasso", { paint: (ctx, px) => this.paint(ctx, px) });
    this.loop = [stage.toPage(first.x, first.y)];
    if (!add) {
      stage.select([]);
    }
    this.begin();
  }

  move(readings: readonly Reading[]): void {
    for (const reading of readings) {
      this.loop.push(this.stage.toPage(reading.x, reading.y));
    }
    this.stage.redrawOverlay();
  }

  private paint(ctx: Ctx, px: number): void {
    ctx.strokeStyle = this.stage.colour("blue");
    ctx.lineWidth = 1.5 * px;
    ctx.setLineDash([6 * px, 4 * px]);
    ctx.beginPath();
    for (const p of this.loop) {
      ctx.lineTo(p.x, p.y);
    }
    ctx.stroke();
  }

  finish(): void {
    const { stage, loop } = this;
    this.end();
    const box = boxOfPoints(loop);
    const travel = Math.hypot(box.x1 - box.x0, box.y1 - box.y0) * stage.view.scale;
    let found: string[] = [];
    if (travel < TAP_TRAVEL) {
      const hit = hitAt(stage, loop[0].x, loop[0].y);
      found = hit ? [hit] : [];
    } else {
      const inside = (b: Box) => inPolygon(loop, (b.x0 + b.x1) / 2, (b.y0 + b.y1) / 2);
      for (const id of stage.strokes.query(box)) {
        if (inside(stage.strokes.box(id) ?? EMPTY_BOX)) {
          found.push(id);
        }
      }
      found.push(...stage.others().flatMap((o) => (inside(o.box) ? [o.element.id] : [])));
    }
    if (!this.add) {
      stage.select(found);
      return;
    }
    const next = new Set(stage.selected);
    for (const id of found) {
      if (travel < TAP_TRAVEL && next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
    }
    stage.select(next);
  }

  drop(): void {
    this.end();
  }
}

/** Moving the selection, or scaling it about the opposite corner. */
export class CarryGesture extends Base {
  private from: Point;
  private box: Box;
  private loose: readonly LooseElement[];
  private fixed: readonly [number, number];
  private last: Reading;
  private readonly reach: number;
  private dx = 0;
  private dy = 0;
  private by = 1;
  private lost = false;

  constructor(
    stage: Stage,
    first: Reading,
    private readonly hold: Corner | "move",
  ) {
    super(stage, hold === "move" ? "move" : "resize", {
      paint: (ctx, px) => this.paint(ctx, px),
      changed: (touched) => {
        if (touched === null || [...stage.selected].some((id) => touched.has(id))) {
          this.lose();
        } else {
          this.takeUpAgain();
        }
      },
    });
    this.last = first;
    this.from = stage.toPage(first.x, first.y);
    this.box = stage.selectionBox() ?? { x0: 0, y0: 0, x1: 0, y1: 0 };
    this.loose = stage.selectedLoose();
    const corners = cornersOf(this.box);
    const fixed = hold === "move" ? corners[0] : corners[(hold + 2) % 4];
    this.fixed = fixed;
    this.reach = Math.hypot(this.from.x - fixed[0], this.from.y - fixed[1]);
    this.begin();
    stage.lift(stage.selected);
  }

  /** Rows moved the selection on the page: the hand holds it where it held it before. */
  private takeUpAgain(): void {
    const { stage } = this;
    const box = stage.selectionBox();
    if (!box) {
      this.lose();
      return;
    }
    const by = box.y0 - this.box.y0;
    this.box = box;
    this.loose = stage.selectedLoose();
    this.from = { x: this.from.x, y: this.from.y + by };
    this.fixed = [this.fixed[0], this.fixed[1] + by];
    stage.lift(stage.selected);
    this.move([this.last]);
  }

  /** Somebody else's version stands (design §4). */
  private lose(): void {
    this.lost = true;
    const { stage } = this;
    this.end();
    stage.drop();
    stage.select([]);
    stage.input.onSelectionLost?.();
  }

  private show(): void {
    this.stage.carry(this.dx, this.dy, this.by, this.fixed[0], this.fixed[1]);
  }

  move(readings: readonly Reading[]): void {
    const last = readings[readings.length - 1];
    if (!last || this.lost) {
      return;
    }
    this.last = last;
    const at = this.stage.toPage(last.x, last.y);
    const width = this.stage.doc.meta.width;
    if (this.hold === "move") {
      [this.dx, this.dy] = heldStep(this.box, at.x - this.from.x, at.y - this.from.y, width);
    } else if (this.reach > 0) {
      const by = Math.hypot(at.x - this.fixed[0], at.y - this.fixed[1]) / this.reach;
      this.by = heldScale(this.box, by, this.fixed[0], this.fixed[1], width);
    }
    this.show();
  }

  private paint(ctx: Ctx, px: number): void {
    const [ox, oy] = this.fixed;
    const x = (v: number) => ox + (v - ox) * this.by + this.dx;
    const y = (v: number) => oy + (v - oy) * this.by + this.dy;
    const { x0, y0, x1, y1 } = this.box;
    this.stage.paintFrame(ctx, px, { x0: x(x0), y0: y(y0), x1: x(x1), y1: y(y1) });
  }

  finish(): void {
    if (this.lost) {
      return;
    }
    const { stage } = this;
    this.end();
    stage.drop();
    if (Math.hypot(this.dx, this.dy) * stage.view.scale < 1 && Math.abs(this.by - 1) < 0.005) {
      return;
    }
    const next =
      this.hold === "move"
        ? moved(this.loose, this.dx, this.dy)
        : scaled(this.loose, this.by, this.fixed[0], this.fixed[1]);
    const put = stage.put(next, "replace");
    if (put) {
      stage.input.onTouch?.(put.elements[0].id);
    }
  }

  drop(): void {
    if (!this.lost) {
      this.end();
      this.stage.drop();
    }
  }
}

/** Puts rows in or takes them out, and tells what really happened: the page may have kept some of them. */
export function changeRoom(stage: Stage, op: PageOp): number {
  const before = stage.doc.bands.length;
  stage.apply(op);
  const rows = stage.doc.bands.length - before;
  if (rows !== 0) {
    stage.input.onRoom?.(rows);
  }
  return rows;
}

/** Pushing everything below a line down, or closing empty rows above it (design §3). */
export class RoomGesture extends Base {
  private readonly from: number;
  private before: string | null;
  private placed: readonly Placed[];
  private cut: number;
  private dragged = false;
  private wanted = 1;
  private state: RoomState = { rows: 1, blocked: false, crosses: false };
  private readonly label: HTMLDivElement;
  private gone = false;

  /** From where a pointer pressed, or at a row boundary for the keyboard. */
  constructor(stage: Stage, start: Reading | { readonly cut: number }) {
    super(stage, "room", {
      paint: (ctx, px) => this.paint(ctx, px),
      changed: () => this.refresh(),
    });
    this.placed = stage.placed();
    const bands = stage.doc.bands;
    this.from = "cut" in start ? 0 : start.y;
    this.cut =
      "cut" in start
        ? Math.max(0, Math.min(bands.length, start.cut))
        : nearestCut(stage.toPage(start.x, start.y).y, bands.length, this.placed);
    this.before = bands[this.cut]?.id ?? null;
    this.label = stage.dom.notes.ownerDocument.createElement("div");
    this.label.className = "font-semibold text-title";
    this.label.style.cssText =
      "position:absolute;height:36px;line-height:36px;padding:0 12px;white-space:nowrap;top:0";
    this.label.style.background = "var(--kb-ink-blue, var(--foreground))";
    this.label.style.color = "var(--kb-paper, var(--background))";
    this.label.style[stage.input.railSide] = "84px";
    stage.dom.notes.append(this.label);
    this.begin();
    this.liftBelow();
    this.update();
  }

  private liftBelow(): void {
    this.stage.lift(new Set(this.placed.filter((p) => p.row >= this.cut).map((p) => p.id)));
  }

  /** Others changed the page: the line stays before its band. */
  private refresh(): void {
    const { stage } = this;
    const row = this.before === null ? stage.doc.bands.length : stage.layout.row(this.before);
    if (row === undefined) {
      this.drop();
      return;
    }
    this.cut = row;
    this.placed = stage.placed();
    this.liftBelow();
    this.update();
  }

  move(readings: readonly Reading[]): void {
    const last = readings[readings.length - 1];
    if (!last || this.gone) {
      return;
    }
    const dy = last.y - this.from;
    this.dragged ||= Math.abs(dy) > TAP_TRAVEL;
    this.wanted = this.dragged ? Math.round(dy / this.stage.view.scale / BAND_HEIGHT) + 0 : 1;
    this.update();
  }

  /** The keyboard's way: the boundary by rows, each where it is asked for, clear or not. */
  step(rows: number): void {
    const { bands } = this.stage.doc;
    const cut = Math.max(0, Math.min(bands.length, this.cut + rows));
    if (cut === this.cut) {
      return;
    }
    this.cut = cut;
    this.before = bands[cut]?.id ?? null;
    this.liftBelow();
    this.update();
    this.tellRow();
  }

  /** And how many rows come or go there. */
  count(by: number): void {
    this.wanted += by;
    this.update();
    this.tellRow();
    // Asked for more than there is: the next key counts from what is shown.
    this.wanted = this.state.rows;
  }

  tellRow(): void {
    const { stage } = this;
    stage.showRow((this.cut + Math.max(0, this.state.rows)) * BAND_HEIGHT);
    this.update();
    stage.dom.spoken.textContent = `Row ${this.cut + 1}. ${this.label.textContent}`;
  }

  private update(): void {
    const free = freeAbove(this.cut, this.stage.doc.bands.length, this.placed);
    const rows = Math.max(-free, this.wanted) + 0;
    this.state = {
      rows,
      blocked: rows !== this.wanted,
      crosses: crossing(this.cut, this.placed).length > 0,
    };
    this.stage.carry(0, rows * BAND_HEIGHT);
    this.label.textContent = roomLabel(this.state);
    const { view, height } = this.stage;
    const line = ((this.cut + rows) * BAND_HEIGHT - view.y) * view.scale;
    this.label.style.transform = `translateY(${Math.max(4, Math.min(height - 42, line - 44))}px)`;
  }

  private paint(ctx: Ctx, px: number): void {
    const { stage, state, cut } = this;
    const width = stage.doc.meta.width;
    const y0 = cut * BAND_HEIGHT;
    const y1 = (cut + state.rows) * BAND_HEIGHT;
    ctx.fillStyle = stage.colour("blue");
    ctx.strokeStyle = ctx.fillStyle;
    ctx.lineWidth = 1.5 * px;
    ctx.globalAlpha = 0.1;
    ctx.fillRect(0, Math.min(y0, y1), width, Math.abs(y1 - y0));
    ctx.globalAlpha = 1;
    for (const y of [y0, y1]) {
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(width, y);
      ctx.stroke();
    }
    const over = crossing(cut, this.placed);
    ctx.strokeStyle = stage.warning;
    ctx.setLineDash([4 * px, 3 * px]);
    for (const stays of [true, false]) {
      let box = EMPTY_BOX;
      for (const p of over) {
        if (p.row < cut === stays) {
          box = unionBox(box, p.box);
        }
      }
      if (box.x1 >= box.x0) {
        const by = stays ? 0 : state.rows * BAND_HEIGHT;
        const b = growBox(box, 3 * px);
        ctx.strokeRect(b.x0, b.y0 + by, b.x1 - b.x0, b.y1 - b.y0);
      }
    }
  }

  private close(): void {
    this.gone = true;
    this.label.remove();
    this.stage.dom.spoken.textContent = "";
    this.end();
    this.stage.drop();
  }

  finish(): void {
    if (this.gone) {
      return;
    }
    // `placed` follows every change, so this counts against the page as it is now.
    const { rows, blocked } = this.state;
    const { stage, before, cut } = this;
    this.close();
    const nothing = roomLabel({ rows: 0, blocked: true, crosses: false });
    if (rows === 0) {
      if (blocked) {
        stage.say(nothing);
      }
      return;
    }
    if (rows > 0) {
      changeRoom(stage, { kind: "room", before, count: rows });
      return;
    }
    const bands = stage.doc.bands.slice(cut + rows, cut).map((b) => b.id);
    if (changeRoom(stage, { kind: "close", bands }) === 0) {
      stage.say(nothing);
    }
  }

  drop(): void {
    if (!this.gone) {
      this.close();
    }
  }
}

/** A disc on this screen only, as long as it is held (KB/AD-17). */
export class PointerDisc extends Base {
  private at: Point;

  constructor(stage: Stage, first: Reading) {
    super(stage, "pointer", { paint: (ctx, px) => this.paint(ctx, px) });
    this.at = stage.toPage(first.x, first.y);
    this.begin();
  }

  move(readings: readonly Reading[]): void {
    const last = readings[readings.length - 1];
    if (last) {
      this.at = this.stage.toPage(last.x, last.y);
      this.stage.redrawOverlay();
    }
  }

  private paint(ctx: Ctx, px: number): void {
    ctx.fillStyle = this.stage.colour("red");
    ctx.strokeStyle = this.stage.paper;
    ctx.lineWidth = 1.5 * px;
    ctx.beginPath();
    ctx.arc(this.at.x, this.at.y, 10 * px, 0, Math.PI * 2);
    ctx.fill();
    ctx.stroke();
  }

  finish(): void {
    this.end();
  }

  drop(): void {
    this.end();
  }
}

/** What a selection's frame offers at a place, if anything. */
export function frameAt(stage: Stage): Box | null {
  const box = stage.selectionBox();
  return box ? frameOf(box, stage.view.scale) : null;
}
