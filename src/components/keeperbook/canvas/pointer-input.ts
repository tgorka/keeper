import { ELEMENT_ATTRIBUTE } from "@/lib/keeperbook/tools";
import { BAND_HEIGHT } from "@/lib/keeperbook/types";
import type { Ending, Frame, Gesture, Holder, Reading } from "./gesture";
import {
  CarryGesture,
  EraseGesture,
  frameAt,
  hitAt,
  LassoGesture,
  PageDrag,
  PointerDisc,
  RoomGesture,
  StrokeGesture,
  TAP_TRAVEL,
} from "./gestures";
import { ROOM_HANDLE } from "./room-handle";
import { grip } from "./selection-ops";
import type { Stage } from "./stage";

/** Touches are a palm for this long after the last pen event. */
const PALM_MS = 350;
/** A hovering pen always trembles; without a word for so long it is gone, whatever the browser forgot to say. */
const HOVER_SILENCE_MS = 1500;
/** A touch gesture this young when the pen comes was a mistake and is taken back. */
const YOUNG_MS = 1000;
/** What one finger had just begun when the second came was the start of moving the page. */
const TENTATIVE_MS = 300;
const TAP_MS = 300;

interface Touch {
  x: number;
  y: number;
  readonly startX: number;
  readonly startY: number;
  readonly since: number;
  moved: boolean;
}

type Contact = Extract<Holder, { by: "pointer" }>;

type PenEvent = PointerEvent & {
  getCoalescedEvents?: () => PointerEvent[];
  getPredictedEvents?: () => PointerEvent[];
};

const isEraser = (e: PointerEvent) =>
  e.pointerType === "pen" && ((e.buttons & 34) !== 0 || e.button === 5);

const INTERACTIVE = "a,button,input,select,textarea,[contenteditable]:not([contenteditable=false])";

/** "Pen only": a finger or a palm does nothing on the paper, whatever lies there, but a button on it is still one. */
export function isIdleTouch(pointerType: string, onPaper: Element | null): boolean {
  const button = onPaper?.closest("button");
  return pointerType === "touch" && (!button || button.hasAttribute(ROOM_HANDLE));
}

/**
 * What each pointer on the page means (KB/AD-8): the pen writes, fingers move the page, a mouse uses the tool in hand.
 * Events are taken as they come and none waits for a frame, so a slow frame costs no ink. What is held, and by whom, only the
 * stage knows; a pointer whose gesture ended without it does nothing more until it lifts.
 */
export class PointerInput {
  /** Space is held: a mouse moves the page. */
  space = false;
  private readonly touches = new Map<number, Touch>();
  /** Palms: touches that do nothing until they lift. */
  private readonly palms = new Set<number>();
  private penSeen = false;
  private hovering = false;
  /** What went down last was a finger that does nothing here. */
  private idle = false;
  private lastPen = Number.NEGATIVE_INFINITY;

  constructor(private readonly stage: Stage) {
    stage.penNear = () => this.penHere();
  }

  /** The pointer that holds something, if one does. */
  private get contact(): Contact | null {
    const holder = this.stage.gesture?.holder;
    return holder?.by === "pointer" ? holder : null;
  }

  private heldBy(e: PointerEvent): Gesture | null {
    return this.contact?.id === e.pointerId ? this.stage.gesture : null;
  }

  /** Whether a pen touches or hovers. */
  private penHere(): boolean {
    return (
      this.contact?.type === "pen" ||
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
    const holder = this.stage.gesture?.holder;
    if (holder?.by === "touches" || (holder?.by === "pointer" && holder.type === "touch")) {
      const young = performance.now() - holder.since < YOUNG_MS;
      this.stage.endGesture(young ? "cancel" : "overtaken");
    }
    this.letTouchesRest();
  }

  private letTouchesRest(): void {
    for (const id of this.touches.keys()) {
      this.palms.add(id);
    }
    this.touches.clear();
  }

  // --- events ---------------------------------------------------------------------------------

  down(e: PointerEvent): void {
    const target = e.target instanceof Element ? e.target : null;
    this.idle = this.stage.input.tools.penOnly && isIdleTouch(e.pointerType, target);
    if (this.idle) {
      e.preventDefault();
      this.palms.add(e.pointerId);
      return;
    }
    if (e.pointerType === "pen") {
      this.sawPen();
    }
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
      this.touchDown(e);
      return;
    }
    if (this.contact?.type === "pen" && this.contact.id !== e.pointerId) {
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
      this.stage.hold(reading, (frame) =>
        this.make(PageDrag, this.contactOf(e, false), frame, [reading]),
      );
      return;
    }
    this.startWork(e, reading, isEraser(e));
  }

  /** The browser's own part of a touch follows its pointer: without it no tap opens a box or moves a caret. */
  touchStart(e: TouchEvent): void {
    if (this.idle) {
      e.preventDefault();
    }
  }

  /** From now on fingers do nothing: what they hold ends where it is. */
  restTouches(): void {
    const holder = this.stage.gesture?.holder;
    if (holder?.by === "touches" || (holder?.by === "pointer" && holder.type === "touch")) {
      this.stage.endGesture("overtaken");
    }
    this.letTouchesRest();
  }

  private contactOf(e: PointerEvent, erasing: boolean): Contact {
    const since = performance.now();
    return { by: "pointer", id: e.pointerId, type: e.pointerType, since, erasing };
  }

  private make<Args extends readonly unknown[], G extends Gesture>(
    Kind: new (stage: Stage, ...args: Args) => G,
    ...args: Args
  ): G {
    return new Kind(this.stage, ...args);
  }

  /** Takes hold of something the pointer works at, which is anything but the page itself. */
  private take<G extends Gesture>(at: Reading, make: (frame: Frame) => G): void {
    this.tellNib(at);
    this.stage.hold(at, make);
  }

  private tellNib(at: Reading): void {
    const { input, dom } = this.stage;
    if (input.onNib) {
      const box = dom.root.getBoundingClientRect();
      input.onNib({ x: box.left + at.x, y: box.top + at.y });
    }
  }

  private takeRoomHandle(e: PointerEvent): void {
    const held = this.stage.gesture !== null && this.stage.gesture.holder.by !== "keys";
    if (held || (e.pointerType === "touch" && this.silent()) || e.button === 2) {
      return;
    }
    e.preventDefault();
    this.capture(e);
    const at = this.reading(e);
    this.take(at, (frame) => this.make(RoomGesture, this.contactOf(e, false), frame, at));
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

  /** Begins what the tool in hand does at a place of the page. Answers whether something is held now. */
  private startWork(e: PointerEvent, at: Reading, erasing: boolean): boolean {
    const { stage } = this;
    const { tools } = stage.input;
    const { tool } = tools;
    const by = this.contactOf(e, erasing);
    const page = stage.toPage(at.x, at.y);
    if (!erasing && (tool === "lasso" || tool === "text" || tool === "picture")) {
      const around = frameAt(stage);
      const corner = around ? grip(around, stage.view.scale, page.x, page.y) : null;
      if (corner !== null && !e.shiftKey) {
        this.take(at, (frame) => this.make(CarryGesture, by, frame, at, corner));
        return true;
      }
    }
    if (!erasing && tool === "text" && e.pointerType === "touch") {
      // This finger may be about to move the page: what it asks for is known when it lifts (`tap`).
      return false;
    }
    if (page.x < 0 || page.x > stage.doc.meta.width || page.y < 0) {
      // The desk beside the paper.
      stage.select([]);
      return false;
    }
    if (erasing || tool === "eraser") {
      this.take(at, (frame) => this.make(EraseGesture, by, frame, at));
    } else if (tool === "pen" || tool === "marker") {
      const native = e.pointerType === "pen" && stage.input.native !== null;
      const drawing = native && stage.nativeDraws();
      const marker = tool === "marker";
      stage.select([]);
      this.take(at, (frame) => this.make(StrokeGesture, by, frame, at, marker, native, drawing));
    } else if (tool === "lasso") {
      if (!e.shiftKey) {
        stage.select([]);
      }
      this.take(at, (frame) => this.make(LassoGesture, by, frame, at, e.shiftKey));
    } else if (tool === "room") {
      this.take(at, (frame) => this.make(RoomGesture, by, frame, at));
    } else if (tool === "pointer") {
      this.take(at, (frame) => this.make(PointerDisc, by, frame, at));
    } else {
      stage.select([]);
      if (tool === "text") {
        this.tellNib(at);
        stage.input.onPlaceText?.(page);
      }
      return false;
    }
    return true;
  }

  /**
   * A mouse or a pen that moves without touching: whatever its pointer still holds ended where it last touched, though nobody
   * said so. The way since then is no ink and rubs out nothing.
   */
  private contactOver(e: PointerEvent): boolean {
    const touches = e.buttons !== 0 || (e.pointerType === "pen" && e.pressure > 0);
    if (e.pointerType === "touch" || touches) {
      return false;
    }
    if (this.contact?.type === e.pointerType) {
      const drags = this.stage.gesture instanceof PageDrag;
      this.stage.endGesture(drags ? "overtaken" : "commit");
    }
    return true;
  }

  move(e: PenEvent): void {
    const hovers = this.contactOver(e);
    if (e.pointerType === "pen") {
      this.hovering = true;
      this.sawPen();
    }
    if (e.pointerType === "touch") {
      this.touchMove(e);
    }
    if (hovers) {
      if (!this.stage.gesture) {
        const { x, y } = this.reading(e);
        this.stage.roomHandle.hover(e.pointerType, x, y);
      }
      return;
    }
    const held = this.heldBy(e);
    if (!held) {
      return;
    }
    const works = !(held instanceof RoomGesture || held instanceof PageDrag);
    if (e.pointerType === "pen" && works && isEraser(e) !== this.contact?.erasing) {
      // The pen's button went down or up on the paper: what was begun counts, and the other thing begins here.
      const erasing = isEraser(e);
      this.stage.endGesture("commit");
      this.startWork(e, this.reading(e), erasing);
      return;
    }
    const merged = e.getCoalescedEvents?.() ?? [];
    const readings = (merged.length > 0 ? merged : [e]).map((one) => this.reading(one));
    held.move(
      readings,
      (e.getPredictedEvents?.() ?? []).slice(0, 4).map((one) => this.reading(one)),
    );
    if (!(held instanceof PageDrag)) {
      this.tellNib(readings[readings.length - 1]);
    }
  }

  up(e: PointerEvent): void {
    if (e.pointerType === "pen") {
      this.lastPen = performance.now();
    }
    this.palms.delete(e.pointerId);
    const held = this.heldBy(e);
    if (held) {
      if (!(held instanceof PageDrag)) {
        held.move([this.reading(e)]);
      }
      this.touches.delete(e.pointerId);
      this.stage.endGesture("commit");
    } else if (e.pointerType === "touch") {
      this.touchUp(e.pointerId, "commit");
    }
  }

  /** The pointer's events go elsewhere from now on. That is no reading: the gesture ends with the last one it had. */
  lost(e: PointerEvent): void {
    this.goes(e, this.stage.gesture instanceof PageDrag ? "overtaken" : "commit");
  }

  /** The system took a pointer away: this one and no other. What it wrote stays (INV-1). */
  cancel(e: PointerEvent): void {
    if (e.pointerType === "pen") {
      this.lastPen = performance.now();
      this.penLeft();
    }
    this.goes(e, "overtaken");
  }

  private goes(e: PointerEvent, how: Ending): void {
    this.palms.delete(e.pointerId);
    if (this.heldBy(e)) {
      this.touches.delete(e.pointerId);
      this.stage.endGesture(how);
    } else {
      this.touchUp(e.pointerId, "overtaken");
    }
  }

  leave(e: PointerEvent): void {
    this.stage.roomHandle.hide();
    if (e.pointerType === "pen" && !this.heldBy(e)) {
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
    this.letTouchesRest();
    return this.stage.endGesture("cancel");
  }

  /** The page is hidden or goes: nothing written is lost. */
  finishAll(): void {
    this.letTouchesRest();
    this.stage.endGesture("overtaken");
  }

  // --- making room by keys (design §8) ----------------------------------------------------------------

  /** The keys are for something else now. */
  dropKeyed(): void {
    if (this.stage.gesture?.holder.by === "keys") {
      this.stage.endGesture("cancel");
    }
  }

  /** Arrows choose the row, plus and minus how many, Enter does it; Escape is `abort`. Answers whether the key was for this. */
  roomKey(key: string): boolean {
    const { stage } = this;
    const keys = ["ArrowUp", "ArrowDown", "+", "=", "-", "Enter"];
    if (!keys.includes(key) || stage.input.tools.tool !== "room" || !stage.input.writable) {
      return false;
    }
    const held = stage.gesture;
    if (!held) {
      const cut = Math.round((stage.view.y + stage.height / 2 / stage.view.scale) / BAND_HEIGHT);
      const room = stage.hold({ x: 0, y: 0 }, (frame) =>
        this.make(RoomGesture, { by: "keys" }, frame, { cut }),
      );
      // It begins with one row to add; minus asks for one to go.
      room.step(0, key === "-" ? -2 : 0);
      return true;
    }
    if (!(held instanceof RoomGesture) || held.holder.by !== "keys") {
      return false;
    }
    if (key === "Enter") {
      stage.endGesture("commit");
    } else if (key === "ArrowUp" || key === "ArrowDown") {
      held.step(key === "ArrowUp" ? -1 : 1, 0);
    } else {
      held.step(0, key === "-" ? -1 : 1);
    }
    return true;
  }

  // --- touches -----------------------------------------------------------------------------------------

  private touchDown(e: PointerEvent): void {
    e.preventDefault();
    const { stage } = this;
    const other = this.contact;
    if (this.silent() || (other && other.type !== "touch")) {
      this.palms.add(e.pointerId);
      return;
    }
    this.capture(e);
    const at = this.reading(e);
    const now = performance.now();
    if (other) {
      // A second finger always moves the page. What the first had just begun was the start of that; older ink is meant and
      // stays as far as it was drawn.
      stage.endGesture(now - other.since < TENTATIVE_MS ? "cancel" : "overtaken");
    }
    stage.stopMotion();
    this.touches.set(e.pointerId, {
      x: at.x,
      y: at.y,
      startX: at.x,
      startY: at.y,
      since: now,
      moved: false,
    });
    const { tools, writable } = stage.input;
    const draws = tools.fingerDraws && writable && tools.tool !== "hand";
    if (this.touches.size === 1 && draws && this.startWork(e, at, false)) {
      return;
    }
    this.regrip();
  }

  /** The touches that move the page changed: go on from where they are. */
  private regrip(): void {
    const { stage } = this;
    const points = this.gripped();
    if (stage.gesture instanceof PageDrag) {
      stage.gesture.regrip(points);
      stage.tellHeld();
      return;
    }
    const since = performance.now();
    stage.hold(points[0], (frame) => this.make(PageDrag, { by: "touches", since }, frame, points));
  }

  private gripped(): Reading[] {
    return [...this.touches.values()].slice(0, 2).map(({ x, y }) => ({ x, y, p: null }));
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
    const { gesture } = this.stage;
    if (gesture?.holder.by === "touches") {
      gesture.move(this.gripped());
    }
  }

  private touchUp(id: number, how: Ending): void {
    const touch = this.touches.get(id);
    if (!touch) {
      return;
    }
    this.touches.delete(id);
    const { gesture } = this.stage;
    if (!(gesture instanceof PageDrag) || gesture.holder.by !== "touches") {
      return;
    }
    if (this.touches.size > 0) {
      this.regrip();
      return;
    }
    const now = performance.now();
    const tap = !touch.moved && now - touch.since < TAP_MS && gesture.single;
    // What the system takes away soon after it came was a palm.
    const palm = how === "overtaken" && now - gesture.holder.since < YOUNG_MS;
    // Read before the page springs back to its rest: this is what the finger pointed at.
    const page = this.stage.toPage(touch.x, touch.y);
    this.stage.endGesture(palm || tap ? "cancel" : how);
    if (tap && how === "commit") {
      this.tap(touch, page);
    }
  }

  /** A finger that drew nothing may still point at things. */
  private tap(touch: Touch, page: { readonly x: number; readonly y: number }): void {
    const { stage } = this;
    const { tool } = stage.input.tools;
    if (tool === "text" && stage.input.writable) {
      stage.select([]);
      if (page.x >= 0 && page.x <= stage.doc.meta.width && page.y >= 0) {
        this.tellNib({ x: touch.startX, y: touch.startY, p: null });
        stage.input.onPlaceText?.(page);
      }
    } else if (tool === "lasso") {
      const hit = hitAt(stage, page.x, page.y);
      stage.select(hit ? [hit] : []);
    }
  }
}
