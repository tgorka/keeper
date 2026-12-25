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
import type { PenPreset, ToolState } from "@/lib/keeperbook/tools";
import {
  BAND_HEIGHT,
  type PageChange,
  type PageElement,
  type PageOp,
  type StrokeElement,
} from "@/lib/keeperbook/types";
import { pressureFactor } from "@/lib/keeperbook/wet-ink";
import { type Frame, Gesture, type Holder, type Reading } from "./gesture";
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
import type { Stage } from "./stage";
import { clampScale, rubberView, type View, zoomAbout } from "./view";
import { WetStroke } from "./wet-stroke";

const RISE = pressureFactor(1) - pressureFactor(0);
const HOLD_MS = 480;
/** After this long without a word from the pen, a predicted point was wrong. */
const PREDICTED_MS = 40;
/** A hand holding still trembles no more than this. */
const HOLD_SLACK = 4;
const HOLD_RESUME = 8;
/** Under this travel, in pixels, a press is a tap. */
export const TAP_TRAVEL = 6;
/** Stretch of time whose movement counts as the speed a finger let go with. */
const SPEED_MS = 90;

/** Writing with the pen or the highlighter. */
export class StrokeGesture extends Gesture {
  readonly kind = "stroke";
  override readonly lasting = true;
  override readonly writes = true;
  /** Counted in the frame, so ink under the pen never moves on the screen, whatever others do to the page meanwhile. */
  private readonly samples: Sample[] = [];
  private wet: WetStroke | null = null;
  /** Which opening of the wet canvas is this stroke's. */
  private wetTurn = 0;
  private readonly options: InkOptions;
  /** The pen as it was when the stroke began. */
  private readonly preset: PenPreset;
  private readonly shapeHold: boolean;
  private shape: RecognisedShape | null = null;
  private holdTimer = 0;
  private predictedTimer = 0;
  private holdAt: Reading;

  constructor(
    stage: Stage,
    holder: Holder,
    frame: Frame,
    private readonly first: Reading,
    private readonly marker: boolean,
    /** A native layer is there and may have drawn: it is told when the ink is dry. */
    private readonly native: boolean,
    /** It draws this stroke for certain, so the page does not. */
    private readonly drawing: boolean,
  ) {
    super(stage, holder, frame);
    const { tools } = stage.input;
    this.preset = marker ? tools.marker : tools.pen;
    this.shapeHold = tools.shapeHold && !marker;
    this.options = { width: this.preset.width, scale: frame.view.scale };
    this.holdAt = first;
  }

  override open(): void {
    this.wetTurn = this.stage.wetTurn;
    if (!this.drawing) {
      this.openWet();
    }
    this.move([this.first]);
  }

  override nativeGone(): void {
    if (this.drawing && !this.wet) {
      this.takeOver();
    }
  }

  /** The native layer draws no more of this stroke, not even if it comes back: from here on the page does. */
  private takeOver(): void {
    this.stage.input.native?.hide();
    if (!this.wet) {
      this.openWet()?.draw(this.samples);
    }
  }

  /** From here on the page draws the wet stroke, all of it so far included. */
  private openWet(): WetStroke | null {
    const { stage, preset } = this;
    const ctx = stage.openWet(this.marker);
    this.wetTurn = stage.wetTurn;
    if (ctx) {
      const colour = stage.colour(preset.ink);
      this.wet = new WetStroke(ctx, this.frame.view, stage.ratio, colour, this.options);
    }
    return this.wet;
  }

  private sample(reading: Reading): Sample {
    const { x, y } = this.frame.still(reading);
    // A pen that lifts says 0: the place counts then, not the press.
    const p =
      reading.p || (reading.p === null ? null : (this.samples[this.samples.length - 1]?.p ?? 0));
    return { x: Math.max(0, Math.min(this.frame.width, x)), y: Math.max(0, y), p };
  }

  protected override moveTo(readings: readonly Reading[], predicted: readonly Reading[]): void {
    const last = readings[readings.length - 1];
    const { scale } = this.options;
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
      pushSample(this.samples, this.sample(reading), scale);
    }
    this.wet?.draw(
      this.samples,
      predicted.map((r) => this.sample(r)),
    );
    window.clearTimeout(this.predictedTimer);
    if (predicted.length > 0) {
      this.predictedTimer = window.setTimeout(() => this.wet?.draw(this.samples), PREDICTED_MS);
    }
    if (this.shapeHold && (away >= HOLD_SLACK || this.holdTimer === 0)) {
      this.holdAt = last;
      window.clearTimeout(this.holdTimer);
      this.holdTimer = window.setTimeout(() => this.recognise(), HOLD_MS);
    }
  }

  private recognise(): void {
    this.shape = recognise(this.samples, this.options.scale);
    if (this.shape) {
      // The raw stroke goes while its shape is shown; the page draws it if the hand goes on.
      if (this.native) {
        this.takeOver();
      }
      this.stage.dom.wet.style.visibility = "hidden";
      this.stage.redrawOverlay();
    }
  }

  override paint(ctx: Ctx): boolean {
    if (this.shape) {
      const r = this.preset.width / 2;
      const line = this.shape.points.map((p) => ({ x: p.x, y: this.frame.now(p.y), r }));
      ctx.strokeStyle = this.stage.colour(this.preset.ink);
      ctx.fillStyle = ctx.strokeStyle;
      drawInk(ctx, inkPath(line, true));
    }
    return true;
  }

  protected override result(): (() => void) | null {
    const { stage, shape, preset, frame } = this;
    const done = finishStroke(this.samples, this.options);
    if (!done) {
      return null;
    }
    const element: StrokeElement = {
      type: "stroke",
      id: newElementId(),
      rev: 1,
      band: "",
      x: done.x,
      y: 0,
      kind: this.marker ? "marker" : "pen",
      ink: preset.ink,
      width: preset.width,
      points: done.points,
      pressure: this.marker ? null : done.pressure,
    };
    const y = frame.now(done.y);
    const shaped = shape && asShape(element, shape, (v) => frame.now(v));
    return () => {
      const { width } = frame;
      const put = stage.put([{ element, y }], "add", { begun: true, width });
      if (put && shaped && stage.doc.elements.get(element.id) === put.elements[0]) {
        // An act of its own: the first undo gives the stroke back as it was written (design §2).
        stage.put([shaped], "replace", { begun: true, width });
      }
      if (put && !put.kept) {
        stage.input.onTouch?.(element.id);
      }
      const box = stage.boxOf(element.id);
      if (box) {
        stage.followAfter(box.y1);
      }
      stage.flushNow();
    };
  }

  protected override clear(): void {
    window.clearTimeout(this.holdTimer);
    window.clearTimeout(this.predictedTimer);
  }

  override done(): void {
    // The wet line stays until the dry one is on the screen; under a shape it must not show again.
    this.stage.closeWet(this.wetTurn, this.native, this.shape !== null);
  }
}

/** The recognised shape in place of the stroke, under the same id. */
function asShape(
  stroke: StrokeElement,
  shape: RecognisedShape,
  now: (y: number) => number,
): LooseElement {
  const x = tenth(shape.points[0].x);
  const y = tenth(now(shape.points[0].y));
  return {
    element: {
      ...stroke,
      kind: "shape",
      x,
      pressure: null,
      points: shape.points.flatMap((p) => [
        Math.round((p.x - x) * 10) + 0,
        Math.round((now(p.y) - y) * 10) + 0,
      ]),
    },
    y,
  };
}

/** Rubbing out: whole strokes, parts of them, or highlights. One drag is one act. */
export class EraseGesture extends Gesture {
  readonly kind = "erase";
  override readonly lasting = true;
  /** Where the tip was last, in the frame. */
  private last: Point;
  private readonly gone = new Map<string, StrokeElement>();
  /** The page as it was when the tip came down. What somebody changed or added since is theirs for all of this drag. */
  private readonly reach: ReadonlyMap<string, PageElement>;
  private readonly eraser: ToolState["eraser"];
  private readonly radius: number;

  constructor(
    stage: Stage,
    holder: Holder,
    frame: Frame,
    private readonly first: Reading,
  ) {
    super(stage, holder, frame);
    this.eraser = stage.input.tools.eraser;
    this.radius = this.eraser.width / 2 / frame.view.scale;
    this.last = frame.still(first);
    this.reach = stage.doc.elements;
  }

  override open(): void {
    this.move([this.first]);
  }

  /** A stroke somebody changed meanwhile, or that is gone, is not ours to rub out. */
  override changed(): boolean {
    for (const [id, stroke] of this.gone) {
      if (this.stage.doc.elements.get(id) !== stroke) {
        this.gone.delete(id);
        this.stage.clearRest(id);
      }
    }
    return true;
  }

  protected override moveTo(readings: readonly Reading[]): void {
    const { frame } = this;
    for (const reading of readings) {
      const next = frame.still(reading);
      this.rub({ ...this.last, y: frame.now(this.last.y) }, { ...next, y: frame.now(next.y) });
      this.last = next;
    }
    this.stage.redrawOverlay();
  }

  private rub(from: Point, to: Point): void {
    const { stage, radius } = this;
    const { mode } = this.eraser;
    for (const id of stage.strokes.query(growBox(boxOfPoints([from, to]), radius))) {
      const stroke = stage.doc.elements.get(id);
      if (
        stroke?.type !== "stroke" ||
        stroke !== this.reach.get(id) ||
        (mode === "mark" && stroke.kind !== "marker")
      ) {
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

  override paint(ctx: Ctx, px: number): boolean {
    ctx.strokeStyle = this.stage.colour("blue");
    ctx.lineWidth = 1.5 * px;
    ctx.beginPath();
    ctx.arc(this.last.x, this.frame.now(this.last.y), this.radius, 0, Math.PI * 2);
    ctx.stroke();
    return true;
  }

  protected override result(): (() => void) | null {
    const { stage, gone } = this;
    if (gone.size === 0) {
      return null;
    }
    const ids = [...gone.keys()];
    const elements = ids
      .flatMap((id) => stage.restsOf(id) ?? [])
      .map(({ stroke, x, y }) =>
        settle(stage.layout, { ...stroke, id: newElementId(), rev: 1, x }, y),
      );
    const ops: PageOp[] = [{ kind: "remove", ids }];
    if (elements.length > 0) {
      ops.push({ kind: "add", elements });
    }
    return () => {
      if (stage.apply(ops) !== null) {
        stage.input.onTouch?.(null);
      }
    };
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
export class LassoGesture extends Gesture {
  readonly kind = "lasso";
  /** The way of the hand, in the frame. */
  private readonly loop: Point[];

  constructor(
    stage: Stage,
    holder: Holder,
    frame: Frame,
    first: Reading,
    private readonly add: boolean,
  ) {
    super(stage, holder, frame);
    this.loop = [frame.still(first)];
  }

  protected override moveTo(readings: readonly Reading[]): void {
    this.loop.push(...readings.map((r) => this.frame.still(r)));
    this.stage.redrawOverlay();
  }

  override paint(ctx: Ctx, px: number): boolean {
    ctx.save();
    ctx.strokeStyle = this.stage.colour("blue");
    ctx.lineWidth = 1.5 * px;
    ctx.setLineDash([6 * px, 4 * px]);
    ctx.beginPath();
    for (const p of this.loop) {
      ctx.lineTo(p.x, this.frame.now(p.y));
    }
    ctx.stroke();
    ctx.restore();
    // What more is chosen to stays marked.
    return !this.add;
  }

  protected override result(): () => void {
    const { stage, frame } = this;
    const loop = this.loop.map((p) => ({ x: p.x, y: frame.now(p.y) }));
    const box = boxOfPoints(loop);
    const travel = Math.hypot(box.x1 - box.x0, box.y1 - box.y0) * frame.view.scale;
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
      return () => stage.select(found);
    }
    const next = new Set(stage.selected);
    for (const id of found) {
      if (travel < TAP_TRAVEL && next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
    }
    return () => stage.select(next);
  }
}

/** Moving the selection, or scaling it about the opposite corner. */
export class CarryGesture extends Gesture {
  readonly kind: "move" | "resize";
  /** What the hand took, as it was then: any other version of it is not in the hand. */
  private readonly taken: ReadonlyMap<string, PageElement>;
  /** What that covers now. */
  private box: Box = { x0: 0, y0: 0, x1: 0, y1: 0 };
  private last: Reading;

  constructor(
    stage: Stage,
    holder: Holder,
    frame: Frame,
    private readonly first: Reading,
    private readonly hold: Corner | "move",
  ) {
    super(stage, holder, frame);
    this.kind = hold === "move" ? "move" : "resize";
    const { elements } = stage.doc;
    this.taken = new Map(
      [...stage.selected].flatMap((id) => {
        const element = elements.get(id);
        return element ? [[id, element]] : [];
      }),
    );
    this.last = first;
  }

  override open(): void {
    this.box = this.stage.boxAround(this.taken.keys()) ?? this.box;
    this.stage.lift(new Set(this.taken.keys()));
    this.show();
  }

  override changed(change: PageChange): boolean {
    for (const [id, element] of this.taken) {
      if (change.doc.elements.get(id) !== element) {
        return false;
      }
    }
    // Rows may have moved it: it is lifted from where it is now.
    this.open();
    return true;
  }

  protected override moveTo(readings: readonly Reading[]): void {
    this.last = readings[readings.length - 1];
    this.show();
  }

  /** What the way of the hand so far makes of the selection as it stands now. */
  private step(): { dx: number; dy: number; by: number; ox: number; oy: number } {
    const { box, frame } = this;
    const hold = this.hold;
    const from = frame.page(this.first);
    const at = frame.page(this.last);
    // Paper that became narrower under the hand is as wide as it was for what the hand holds.
    if (hold === "move") {
      const [dx, dy] = heldStep(box, at.x - from.x, at.y - from.y, frame.width);
      return { dx, dy, by: 1, ox: 0, oy: 0 };
    }
    const [ox, oy] = cornersOf(box)[(hold + 2) % 4];
    const reach = Math.hypot(from.x - ox, from.y - oy);
    const by = reach > 0 ? Math.hypot(at.x - ox, at.y - oy) / reach : 1;
    return { dx: 0, dy: 0, by: heldScale(box, by, ox, oy, frame.width), ox, oy };
  }

  private show(): void {
    const { dx, dy, by, ox, oy } = this.step();
    this.stage.carry(dx, dy, by, ox, oy);
  }

  override paint(ctx: Ctx, px: number): boolean {
    const { dx, dy, by, ox, oy } = this.step();
    const x = (v: number) => ox + (v - ox) * by + dx;
    const y = (v: number) => oy + (v - oy) * by + dy;
    const { x0, y0, x1, y1 } = this.box;
    this.stage.paintFrame(ctx, px, { x0: x(x0), y0: y(y0), x1: x(x1), y1: y(y1) });
    return true;
  }

  protected override result(): (() => void) | null {
    const { stage, frame } = this;
    const { dx, dy, by, ox, oy } = this.step();
    if (Math.hypot(dx, dy) * frame.view.scale < 1 && Math.abs(by - 1) < 0.005) {
      return null;
    }
    const loose = stage.looseOf(this.taken.keys());
    const next = this.kind === "move" ? moved(loose, dx, dy) : scaled(loose, by, ox, oy);
    return () => {
      const put = stage.put(next, "replace", { width: frame.width });
      if (put) {
        stage.input.onTouch?.(put.elements[0].id);
      }
    };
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
export class RoomGesture extends Gesture {
  readonly kind = "room";
  /** By keys the row is brought into sight; under a pointer the page stays. */
  override readonly movesView: boolean;
  private before: string | null;
  private placed: readonly Placed[];
  private cut: number;
  private dragged = false;
  private wanted = 1;
  private state: RoomState = { rows: 1, blocked: false, crosses: false };
  private label: HTMLDivElement | null = null;

  /** From where a pointer pressed, or at a row boundary for the keys. */
  constructor(
    stage: Stage,
    holder: Holder,
    frame: Frame,
    private readonly start: Reading | { readonly cut: number },
  ) {
    super(stage, holder, frame);
    this.movesView = "cut" in start;
    this.placed = stage.placed();
    const bands = stage.doc.bands;
    this.cut =
      "cut" in start
        ? Math.max(0, Math.min(bands.length, start.cut))
        : nearestCut(frame.page(start).y, bands.length, this.placed);
    this.before = bands[this.cut]?.id ?? null;
  }

  override open(): void {
    const { stage } = this;
    const label = stage.dom.notes.ownerDocument.createElement("div");
    label.className = "font-semibold text-title";
    label.style.cssText =
      "position:absolute;height:36px;line-height:36px;padding:0 12px;white-space:nowrap;top:0";
    label.style.background = "var(--kb-ink-blue, var(--foreground))";
    label.style.color = "var(--kb-paper, var(--background))";
    label.style[stage.input.railSide] = "84px";
    stage.dom.notes.append(label);
    this.label = label;
    this.liftBelow();
  }

  private liftBelow(): void {
    this.stage.lift(new Set(this.placed.filter((p) => p.row >= this.cut).map((p) => p.id)));
    this.update();
  }

  /** The line stays before its band; without that there is no line. */
  override changed(): boolean {
    const stage = this.stage;
    const before = this.before;
    const row = before === null ? stage.doc.bands.length : stage.layout.row(before);
    if (row === undefined) {
      return false;
    }
    this.cut = row;
    this.placed = stage.placed();
    this.liftBelow();
    return true;
  }

  protected override moveTo(readings: readonly Reading[]): void {
    if ("cut" in this.start) {
      return;
    }
    const dy = readings[readings.length - 1].y - this.start.y;
    this.dragged ||= Math.abs(dy) > TAP_TRAVEL;
    this.wanted = this.dragged ? Math.round(dy / this.frame.view.scale / BAND_HEIGHT) + 0 : 1;
    this.update();
  }

  /** The keys' way: the boundary by rows, each where it is asked for, clear or not, and how many come or go there. */
  step(rows: number, more: number): void {
    const { bands } = this.stage.doc;
    const cut = Math.max(0, Math.min(bands.length, this.cut + rows));
    if (cut !== this.cut) {
      this.cut = cut;
      this.before = bands[cut]?.id ?? null;
      this.liftBelow();
    }
    this.wanted += more;
    this.update();
    this.stage.showRow((this.cut + Math.max(0, this.state.rows)) * BAND_HEIGHT);
    this.update();
    this.stage.dom.spoken.textContent = `Row ${this.cut + 1}. ${roomLabel(this.state)}`;
    // Asked for more than there is: the next key counts from what is shown.
    this.wanted = this.state.rows;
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
    if (this.label) {
      this.label.textContent = roomLabel(this.state);
      const { view, height } = this.stage;
      const line = ((this.cut + rows) * BAND_HEIGHT - view.y) * view.scale;
      this.label.style.transform = `translateY(${Math.max(4, Math.min(height - 42, line - 44))}px)`;
    }
  }

  override paint(ctx: Ctx, px: number): boolean {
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
    return true;
  }

  protected override result(): (() => void) | null {
    // `placed` follows every change, so this counts against the page as it is now.
    const { rows, blocked } = this.state;
    const { stage, before, cut } = this;
    const nothing = () => stage.say(roomLabel({ rows: 0, blocked: true, crosses: false }));
    if (rows === 0) {
      return blocked ? nothing : null;
    }
    if (rows > 0) {
      return () => void changeRoom(stage, { kind: "room", before, count: rows });
    }
    const bands = stage.doc.bands.slice(cut + rows, cut).map((b) => b.id);
    return () => {
      if (changeRoom(stage, { kind: "close", bands }) === 0) {
        nothing();
      }
    };
  }

  protected override clear(): void {
    this.label?.remove();
    this.stage.dom.spoken.textContent = "";
  }
}

/** A disc on this screen only, as long as it is held (KB/AD-17). */
export class PointerDisc extends Gesture {
  readonly kind = "pointer";
  private at: Reading;

  constructor(stage: Stage, holder: Holder, frame: Frame, first: Reading) {
    super(stage, holder, frame);
    this.at = first;
  }

  protected override moveTo(readings: readonly Reading[]): void {
    this.at = readings[readings.length - 1];
    this.stage.redrawOverlay();
  }

  override paint(ctx: Ctx, px: number): boolean {
    const { x, y } = this.frame.page(this.at);
    ctx.fillStyle = this.stage.colour("red");
    ctx.strokeStyle = this.stage.paper;
    ctx.lineWidth = 1.5 * px;
    ctx.beginPath();
    ctx.arc(x, y, 10 * px, 0, Math.PI * 2);
    ctx.fill();
    ctx.stroke();
    return true;
  }
}

interface Grip {
  readonly x: number;
  readonly y: number;
  /** Distance of two fingers, 0 for one pointer. */
  readonly spread: number;
}

function gripOf(points: readonly Point[]): Grip {
  const [a, b] = points;
  return b
    ? {
        x: (a.x + b.x) / 2,
        y: (a.y + b.y) / 2,
        spread: Math.max(1, Math.hypot(a.x - b.x, a.y - b.y)),
      }
    : { x: a.x, y: a.y, spread: 0 };
}

/** Moving or zooming the page with one or two touches, or with a dragging mouse or pen. */
export class PageDrag extends Gesture {
  override readonly movesView = true;
  private grip: Grip;
  /** Where the page would be without its limits. */
  private free: View;
  private trail: { t: number; x: number; y: number }[] = [];
  /** More than one finger had a part in it: whatever is left of it at the end is no tap. */
  private shared: boolean;

  constructor(stage: Stage, holder: Holder, frame: Frame, points: readonly Point[]) {
    super(stage, holder, frame);
    this.grip = gripOf(points);
    this.free = frame.view;
    this.shared = points.length > 1;
  }

  /** One finger alone, from the first moment to the last. */
  get single(): boolean {
    return !this.shared;
  }

  get kind(): "pan" | "zoom" {
    return this.grip.spread > 0 ? "zoom" : "pan";
  }

  /** Other fingers hold the page now: it goes on from where they are. */
  regrip(points: readonly Point[]): void {
    this.grip = gripOf(points);
    this.shared ||= points.length > 1;
    this.free = this.stage.view;
    this.trail = [];
  }

  override changed(_: PageChange, by: number): boolean {
    this.free = { ...this.free, y: this.free.y + by };
    return true;
  }

  protected override moveTo(points: readonly Point[]): void {
    const { grip, stage } = this;
    const at = gripOf(points);
    const extent = stage.extent();
    const by = grip.spread > 0 && at.spread > 0 ? at.spread / grip.spread : 1;
    const scale = clampScale(this.free.scale * by, extent);
    const zoomed = zoomAbout(this.free, scale, grip.x, grip.y);
    this.free = {
      scale,
      x: zoomed.x - (at.x - grip.x) / scale,
      y: zoomed.y - (at.y - grip.y) / scale,
    };
    this.grip = at;
    const now = performance.now();
    this.trail = [...this.trail, { t: now, x: at.x, y: at.y }].filter((p) => now - p.t <= SPEED_MS);
    stage.setView(rubberView(this.free, extent));
  }

  /** Let go: the page runs on for a moment, or goes where it may rest. */
  protected override result(): () => void {
    const { stage } = this;
    const now = performance.now();
    const trail = this.trail.filter((p) => now - p.t <= SPEED_MS);
    const first = trail[0];
    const last = trail[trail.length - 1];
    const ms = first && last ? last.t - first.t : 0;
    return this.kind === "pan" && ms > 8
      ? () => stage.coast((last.x - first.x) / ms, (last.y - first.y) / ms)
      : () => stage.settleView();
  }
}

/** What a selection's frame offers at a place, if anything. */
export function frameAt(stage: Stage): Box | null {
  const box = stage.selectionBox();
  return box ? frameOf(box, stage.view.scale) : null;
}
