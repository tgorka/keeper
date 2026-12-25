import { ELEMENT_ATTRIBUTE } from "@/lib/keeperbook/tools";
import { BAND_HEIGHT } from "@/lib/keeperbook/types";
import {
  CarryGesture,
  EraseGesture,
  frameAt,
  hitAt,
  LassoGesture,
  PointerDisc,
  type PointerGesture,
  type Reading,
  RoomGesture,
  StrokeGesture,
  TAP_TRAVEL,
} from "./gestures";
import { ROOM_HANDLE } from "./room-handle";
import { grip } from "./selection-ops";
import type { ActiveGesture, Stage } from "./stage";
import { clampScale, rubberView, type View, zoomAbout } from "./view";

/** Touches are a palm for this long after the last pen event. */
const PALM_MS = 350;
/** A hovering pen always trembles; without a word for so long it is gone, whatever the browser forgot to say. */
const HOVER_SILENCE_MS = 1500;
/** A touch gesture this young, when the pen or a second finger comes, was a mistake and is taken back. */
const YOUNG_MS = 1000;
const TENTATIVE_MS = 300;
const TAP_MS = 300;
/** Stretch of time whose movement counts as the speed a finger let go with. */
const SPEED_MS = 90;

interface Touch {
  x: number;
  y: number;
  readonly startX: number;
  readonly startY: number;
  readonly since: number;
  moved: boolean;
  readonly target: Element | null;
}

/** Moving or zooming the page with one or two touches, or a dragging mouse or pen. */
interface PageDrag {
  readonly active: ActiveGesture;
  readonly before: View;
  readonly since: number;
  /** Place and spread of the touches at the last step. */
  x: number;
  y: number;
  spread: number;
  /** Where the page would be without its limits. */
  free: View;
  trail: { t: number; x: number; y: number }[];
}

interface Writer {
  readonly id: number;
  readonly type: string;
  readonly since: number;
  gesture: PointerGesture;
  erasing: boolean;
}

type PenEvent = PointerEvent & {
  getCoalescedEvents?: () => PointerEvent[];
  getPredictedEvents?: () => PointerEvent[];
};

const isEraser = (e: PointerEvent) =>
  e.pointerType === "pen" && ((e.buttons & 34) !== 0 || e.button === 5);

const INTERACTIVE = "a,button,input,select,textarea,[contenteditable]:not([contenteditable=false])";

/**
 * What each pointer on the page means (KB/AD-8): the pen writes, fingers move the page, a mouse uses the tool in hand.
 * Events are taken as they come and none waits for a frame, so a slow frame costs no ink.
 */
export class PointerInput {
  /** Space is held: a mouse moves the page. */
  space = false;
  private writer: Writer | null = null;
  private drag: PageDrag | null = null;
  /** Pointer dragging the page alone: a mouse, a pen, or the one finger. */
  private dragger: number | null = null;
  private readonly touches = new Map<number, Touch>();
  /** Palms: touches that do nothing until they lift. */
  private readonly palms = new Set<number>();
  private penSeen = false;
  private hovering = false;
  private lastPen = Number.NEGATIVE_INFINITY;
  /** Room made by keys: no pointer holds it. */
  private keyed: RoomGesture | null = null;

  constructor(private readonly stage: Stage) {
    stage.penNear = () => this.penHere();
  }

  /** Whether a pen touches or hovers. */
  private penHere(): boolean {
    return (
      this.writer?.type === "pen" ||
      (this.hovering && performance.now() - this.lastPen < HOVER_SILENCE_MS)
    );
  }

  private silent(): boolean {
    return this.penHere() || performance.now() - this.lastPen < PALM_MS;
  }

  private sawPen(): void {
    this.lastPen = performance.now();
    if (!this.penSeen) {
      this.penSeen = true;
      this.stage.input.onPenSeen?.();
    }
    this.dropPalms();
  }

  /** The hand came down before the pen: what it did is undone, and it does nothing more. */
  private dropPalms(): void {
    if (this.touches.size === 0) {
      return;
    }
    const now = performance.now();
    if (this.writer?.type === "touch") {
      const { gesture, since } = this.writer;
      this.writer = null;
      if (now - since < YOUNG_MS) {
        gesture.drop();
      } else {
        gesture.finish();
      }
    }
    if (this.drag && this.dragger === null) {
      this.stopDrag(now - this.drag.since < YOUNG_MS ? "undo" : "stay");
    }
    for (const id of this.touches.keys()) {
      this.palms.add(id);
    }
    this.touches.clear();
  }

  // --- events ---------------------------------------------------------------------------------

  down(e: PointerEvent): void {
    const target = e.target instanceof Element ? e.target : null;
    if (e.pointerType === "pen") {
      this.sawPen();
    }
    this.dropKeyed();
    if (target?.closest(`[${ROOM_HANDLE}]`)) {
      this.takeRoomHandle(e);
      return;
    }
    if (target && this.leavesToContent(target)) {
      return;
    }
    if (e.pointerType === "mouse" && e.button === 2) {
      return;
    }
    if (e.pointerType === "touch") {
      this.touchDown(e, target);
      return;
    }
    if (this.writer?.type === "pen" && this.writer.id !== e.pointerId) {
      // A mouse beside the writing pen.
      return;
    }
    // Whatever has not ended by now never will: its last event got lost, its ink does not.
    this.finishAll();
    e.preventDefault();
    this.capture(e);
    this.stage.stopMotion();
    this.stage.dom.root.focus({ preventScroll: true });
    const reading = this.reading(e);
    const { tool } = this.stage.input.tools;
    if (tool === "hand" || !this.stage.input.writable || e.button === 1 || this.space) {
      this.dragger = e.pointerId;
      this.startDrag([reading], "pan");
      return;
    }
    this.startWriting(e, reading, isEraser(e));
  }

  private takeRoomHandle(e: PointerEvent): void {
    if (
      this.writer ||
      this.drag ||
      (e.pointerType === "touch" && this.silent()) ||
      e.button === 2
    ) {
      return;
    }
    e.preventDefault();
    this.capture(e);
    const at = this.reading(e);
    this.writer = {
      id: e.pointerId,
      type: e.pointerType,
      since: performance.now(),
      gesture: new RoomGesture(this.stage, at),
      erasing: false,
    };
  }

  /** Whether a press belongs to a text box, a button or anything else that knows what to do with it. */
  private leavesToContent(target: Element): boolean {
    const { root } = this.stage.dom;
    const own = target.closest(INTERACTIVE);
    if (own && own !== root && root.contains(own)) {
      return true;
    }
    if (this.stage.input.tools.tool !== "text") {
      return false;
    }
    const id = target.closest(`[${ELEMENT_ATTRIBUTE}]`)?.getAttribute(ELEMENT_ATTRIBUTE);
    return id != null && this.stage.doc.elements.get(id)?.type === "text";
  }

  private capture(e: PointerEvent): void {
    try {
      this.stage.dom.root.setPointerCapture(e.pointerId);
    } catch {
      // The pointer is gone already; its up or cancel is on the way.
    }
  }

  private reading(e: PointerEvent): Reading {
    const { x, y } = this.stage.local(e.clientX, e.clientY);
    return { x, y, p: e.pointerType === "pen" ? e.pressure : null };
  }

  private startWriting(e: PointerEvent, reading: Reading, erasing: boolean): void {
    const gesture = this.gestureFor(e, reading, erasing);
    if (gesture) {
      this.writer = {
        id: e.pointerId,
        type: e.pointerType,
        since: performance.now(),
        gesture,
        erasing,
      };
    }
  }

  private gestureFor(e: PointerEvent, at: Reading, erasing: boolean): PointerGesture | null {
    const { stage } = this;
    const { tools } = stage.input;
    const page = stage.toPage(at.x, at.y);
    if (!erasing && ["lasso", "text", "picture"].includes(tools.tool)) {
      const frame = frameAt(stage);
      const hold = frame ? grip(frame, stage.view.scale, page.x, page.y) : null;
      if (hold !== null && !e.shiftKey) {
        return new CarryGesture(stage, at, hold);
      }
    }
    if (page.x < 0 || page.x > stage.doc.meta.width || page.y < 0) {
      // The desk beside the paper.
      stage.select([]);
      return null;
    }
    if (erasing) {
      return new EraseGesture(stage, at);
    }
    switch (tools.tool) {
      case "pen":
      case "marker": {
        stage.select([]);
        const native = e.pointerType === "pen" ? stage.input.native : null;
        const drawing = native?.drawing === true;
        return new StrokeGesture(stage, at, tools.tool === "marker", native !== null, drawing);
      }
      case "eraser":
        return new EraseGesture(stage, at);
      case "lasso":
        return new LassoGesture(stage, at, e.shiftKey);
      case "room":
        return new RoomGesture(stage, at);
      case "pointer":
        return new PointerDisc(stage, at);
      case "text":
        stage.select([]);
        stage.input.onPlaceText?.(page);
        return null;
      default:
        stage.select([]);
        return null;
    }
  }

  /**
   * A mouse or a pen that moves without touching: whatever its pointer still holds ended where it last touched, though nobody
   * said so. The way since then is no ink and rubs out nothing.
   */
  private contactOver(e: PointerEvent): void {
    const touches = e.buttons !== 0 || (e.pointerType === "pen" && e.pressure > 0);
    if (e.pointerType === "touch" || touches) {
      return;
    }
    const { writer } = this;
    if (writer?.type === e.pointerType) {
      this.writer = null;
      writer.gesture.finish();
    }
    if (this.dragger === e.pointerId) {
      this.stopDrag("stay");
    }
  }

  move(e: PenEvent): void {
    this.contactOver(e);
    if (e.pointerType === "pen") {
      this.hovering = true;
      this.sawPen();
    }
    if (e.pointerType === "touch" && this.touches.has(e.pointerId)) {
      this.touchMove(e);
      if (this.writer?.id !== e.pointerId) {
        return;
      }
    }
    if (this.dragger === e.pointerId && e.pointerType !== "touch") {
      this.dragTo([this.reading(e)]);
      return;
    }
    const { writer } = this;
    if (!writer && !this.drag && e.pointerType !== "touch") {
      const { x, y } = this.reading(e);
      this.stage.roomHandle.hover(e.pointerType, x, y);
    }
    if (!writer || writer.id !== e.pointerId) {
      return;
    }
    const merged = e.getCoalescedEvents?.() ?? [];
    const events = merged.length > 0 ? merged : [e];
    if (
      e.pointerType === "pen" &&
      writer.gesture.kind !== "room" &&
      isEraser(e) !== writer.erasing
    ) {
      // The pen's button went down or up on the paper: what was begun counts, and the other thing begins here.
      writer.gesture.finish();
      this.writer = null;
      this.startWriting(e, this.reading(e), !writer.erasing);
      return;
    }
    writer.gesture.move(
      events.map((one) => this.reading(one)),
      (e.getPredictedEvents?.() ?? []).slice(0, 4).map((one) => this.reading(one)),
    );
  }

  up(e: PointerEvent): void {
    if (e.pointerType === "pen") {
      this.lastPen = performance.now();
    }
    this.palms.delete(e.pointerId);
    if (this.writer?.id === e.pointerId) {
      const { gesture } = this.writer;
      gesture.move([this.reading(e)], []);
      this.writer = null;
      this.touches.delete(e.pointerId);
      gesture.finish();
      return;
    }
    if (e.pointerType === "touch") {
      this.touchUp(e.pointerId, true);
      return;
    }
    if (this.dragger === e.pointerId) {
      this.stopDrag("run");
    }
  }

  /** The pointer's events go elsewhere from now on. That is no reading: the gesture ends with the last one it had. */
  lost(e: PointerEvent): void {
    this.palms.delete(e.pointerId);
    if (this.writer?.id === e.pointerId) {
      const { gesture } = this.writer;
      this.writer = null;
      this.touches.delete(e.pointerId);
      gesture.finish();
    } else if (this.touches.has(e.pointerId)) {
      this.touchUp(e.pointerId, false);
    } else if (this.dragger === e.pointerId) {
      this.stopDrag("stay");
    }
  }

  /** The system took a pointer away: this one and no other. What it wrote stays (INV-1). */
  cancel(e: PointerEvent): void {
    this.palms.delete(e.pointerId);
    if (e.pointerType === "pen") {
      this.lastPen = performance.now();
      this.penLeft();
    }
    if (this.writer?.id === e.pointerId) {
      const { gesture } = this.writer;
      this.writer = null;
      this.touches.delete(e.pointerId);
      if (gesture.kind === "stroke" || gesture.kind === "erase") {
        gesture.finish();
      } else {
        gesture.drop();
      }
      return;
    }
    if (e.pointerType === "touch") {
      this.touchUp(e.pointerId, false);
      return;
    }
    if (this.dragger === e.pointerId) {
      this.stopDrag("stay");
    }
  }

  leave(e: PointerEvent): void {
    this.stage.roomHandle.hide();
    if (e.pointerType === "pen" && this.writer?.id !== e.pointerId) {
      this.lastPen = performance.now();
      this.penLeft();
    }
  }

  private penLeft(): void {
    if (this.hovering) {
      this.hovering = false;
      this.stage.restartFollow();
    }
  }

  /** Whether something was under way; then it is as if it had not begun. */
  abort(): boolean {
    const had = this.writer !== null || this.drag !== null || this.keyed !== null;
    this.dropKeyed();
    const gesture = this.writer?.gesture;
    this.writer = null;
    for (const id of this.touches.keys()) {
      this.palms.add(id);
    }
    this.touches.clear();
    gesture?.drop();
    if (this.drag) {
      this.stopDrag("undo");
    }
    return had;
  }

  /** The window lost its focus or the page goes: nothing written is lost. */
  finishAll(): void {
    this.dropKeyed();
    const gesture = this.writer?.gesture;
    this.writer = null;
    this.touches.clear();
    if (gesture?.kind === "stroke" || gesture?.kind === "erase") {
      gesture.finish();
    } else {
      gesture?.drop();
    }
    if (this.drag) {
      this.stopDrag("stay");
    }
  }

  // --- making room by keys (design §8) ----------------------------------------------------------------

  dropKeyed(): void {
    const { keyed } = this;
    this.keyed = null;
    keyed?.drop();
  }

  /** Arrows choose the row, plus and minus how many, Enter does it; Escape is `abort`. Answers whether the key was for this. */
  roomKey(key: string): boolean {
    const { stage, keyed } = this;
    const keys = ["ArrowUp", "ArrowDown", "+", "=", "-", "Enter"];
    if (!keys.includes(key) || stage.input.tools.tool !== "room" || !stage.input.writable) {
      return false;
    }
    if (!keyed) {
      if (stage.gesture) {
        return false;
      }
      stage.stopMotion();
      const middle = stage.view.y + stage.height / 2 / stage.view.scale;
      this.keyed = new RoomGesture(stage, { cut: Math.round(middle / BAND_HEIGHT) });
      // It begins with one row to add; minus asks for one to go.
      this.keyed.count(key === "-" ? -2 : 0);
    } else if (key === "Enter") {
      this.keyed = null;
      keyed.finish();
    } else if (key === "ArrowUp" || key === "ArrowDown") {
      keyed.step(key === "ArrowUp" ? -1 : 1);
    } else {
      keyed.count(key === "-" ? -1 : 1);
    }
    return true;
  }

  // --- touches -----------------------------------------------------------------------------------------

  private touchDown(e: PointerEvent, target: Element | null): void {
    e.preventDefault();
    if (this.silent() || (this.writer && this.writer.type !== "touch")) {
      this.palms.add(e.pointerId);
      return;
    }
    this.capture(e);
    const at = this.reading(e);
    const now = performance.now();
    if (this.writer) {
      // A second finger always moves the page. What the first had just begun was the start of that; older ink is meant and
      // stays as far as it was drawn.
      const { gesture, since } = this.writer;
      this.writer = null;
      const ink = gesture.kind === "stroke" || gesture.kind === "erase";
      if (ink && now - since >= TENTATIVE_MS) {
        gesture.finish();
      } else {
        gesture.drop();
      }
    }
    this.stage.stopMotion();
    this.touches.set(e.pointerId, {
      x: at.x,
      y: at.y,
      startX: at.x,
      startY: at.y,
      since: now,
      moved: false,
      target,
    });
    const { tools, writable } = this.stage.input;
    if (this.touches.size === 1 && tools.fingerDraws && writable && tools.tool !== "hand") {
      this.startWriting(e, at, false);
      if (this.writer) {
        return;
      }
    }
    this.regrip();
  }

  /** The touches that move the page changed: go on from where they are. */
  private regrip(): void {
    const points = [...this.touches.values()].slice(0, 2);
    if (points.length === 0) {
      return;
    }
    this.dragger = null;
    const before = this.drag;
    if (before) {
      this.stage.end(before.active);
    }
    this.startDrag(points, points.length > 1 ? "zoom" : "pan", before);
  }

  private touchMove(e: PointerEvent): void {
    const touch = this.touches.get(e.pointerId);
    if (!touch) {
      return;
    }
    const at = this.reading(e);
    touch.x = at.x;
    touch.y = at.y;
    touch.moved ||= Math.hypot(at.x - touch.startX, at.y - touch.startY) > TAP_TRAVEL;
    if (this.drag && !this.writer) {
      this.dragTo([...this.touches.values()].slice(0, 2));
    }
  }

  private touchUp(id: number, lifted: boolean): void {
    const touch = this.touches.get(id);
    if (!touch) {
      return;
    }
    this.touches.delete(id);
    const now = performance.now();
    if (this.touches.size > 0) {
      this.regrip();
      return;
    }
    if (!this.drag) {
      return;
    }
    if (!lifted) {
      // The system judged it a palm.
      this.stopDrag(now - this.drag.since < YOUNG_MS ? "undo" : "stay");
      return;
    }
    const tap = !touch.moved && now - touch.since < TAP_MS && this.drag.active.kind === "pan";
    this.stopDrag(tap ? "undo" : "run");
    if (tap) {
      this.tap(touch);
    }
  }

  /** A finger that does not draw may still point at things. */
  private tap(touch: Touch): void {
    const { stage } = this;
    const { tool } = stage.input.tools;
    const page = stage.toPage(touch.startX, touch.startY);
    if (tool === "text" && stage.input.writable && page.x >= 0 && page.x <= stage.doc.meta.width) {
      stage.input.onPlaceText?.(page);
    } else if (tool === "lasso") {
      const hit = hitAt(stage, page.x, page.y);
      stage.select(hit ? [hit] : []);
    }
  }

  // --- moving the page ------------------------------------------------------------------------------------

  private startDrag(
    points: readonly { x: number; y: number }[],
    kind: "pan" | "zoom",
    before: PageDrag | null = null,
  ): void {
    const { x, y, spread } = middle(points);
    const active: ActiveGesture = { kind };
    this.stage.begin(active);
    this.drag = {
      active,
      before: before?.before ?? this.stage.view,
      since: before?.since ?? performance.now(),
      x,
      y,
      spread,
      free: this.stage.view,
      trail: [],
    };
  }

  private dragTo(points: readonly { x: number; y: number }[]): void {
    const { drag, stage } = this;
    if (!drag) {
      return;
    }
    const at = middle(points);
    const extent = stage.extent();
    const by = drag.spread > 0 && at.spread > 0 ? at.spread / drag.spread : 1;
    const scale = clampScale(drag.free.scale * by, extent);
    const zoomed = zoomAbout(drag.free, scale, drag.x, drag.y);
    drag.free = {
      scale,
      x: zoomed.x - (at.x - drag.x) / scale,
      y: zoomed.y - (at.y - drag.y) / scale,
    };
    drag.x = at.x;
    drag.y = at.y;
    drag.spread = at.spread;
    const now = performance.now();
    drag.trail.push({ t: now, x: at.x, y: at.y });
    drag.trail = drag.trail.filter((p) => now - p.t <= SPEED_MS);
    stage.setView(rubberView(drag.free, extent));
  }

  private stopDrag(how: "run" | "stay" | "undo"): void {
    const { drag, stage } = this;
    if (!drag) {
      return;
    }
    this.drag = null;
    this.dragger = null;
    stage.end(drag.active);
    if (how === "undo") {
      stage.setView(drag.before);
      return;
    }
    const now = performance.now();
    const trail = drag.trail.filter((p) => now - p.t <= SPEED_MS);
    const first = trail[0];
    const last = trail[trail.length - 1];
    if (how === "run" && drag.active.kind === "pan" && first && last && last.t - first.t > 8) {
      const ms = last.t - first.t;
      stage.coast((last.x - first.x) / ms, (last.y - first.y) / ms);
    } else {
      stage.settleView();
    }
  }
}

function middle(points: readonly { x: number; y: number }[]): {
  x: number;
  y: number;
  spread: number;
} {
  const [a, b] = points;
  return b
    ? {
        x: (a.x + b.x) / 2,
        y: (a.y + b.y) / 2,
        spread: Math.max(1, Math.hypot(a.x - b.x, a.y - b.y)),
      }
    : { x: a.x, y: a.y, spread: 0 };
}
