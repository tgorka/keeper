import { toast } from "sonner";
import { logFailure } from "@/lib/failure";
import { type Box, EMPTY_BOX, isEmptyBox, moveBox, unionBox } from "@/lib/keeperbook/ink/geometry";
import { GridIndex } from "@/lib/keeperbook/ink/grid-index";
import {
  ELEMENT_ATTRIBUTE,
  type SurfaceEvents,
  type SurfaceGesture,
  type ToolState,
} from "@/lib/keeperbook/tools";
import {
  BAND_HEIGHT,
  BOARD_WIDTH,
  type InkName,
  type PageChange,
  type PageElement,
  type PageModel,
  type PageOp,
  type PagePeer,
  type StrokeElement,
} from "@/lib/keeperbook/types";
import type { NativeWetInk, WetInkRect, WetInkStyle } from "@/lib/keeperbook/wet-ink";
import type { PageClipboard } from "./clipboard";
import { type Ending, Frame, type Gesture } from "./gesture";
import { InkLayer, type InkSource, type PlacedStroke, type Viewport } from "./ink-layer";
import { KeyboardRoom, type ScreenPlace } from "./keyboard-room";
import { PageLayout, Place } from "./layout";
import type { Ctx } from "./paint";
import { PeerNotes } from "./peer-notes";
import type { Placed } from "./room";
import { RoomHandle } from "./room-handle";
import {
  cornersOf,
  frameOf,
  heldStep,
  type LooseElement,
  loosen,
  moved,
  recoloured,
  renewed,
  settle,
} from "./selection-ops";
import {
  clampScale,
  clampView,
  type Extent,
  FOLLOW_MOVE_MS,
  FOLLOW_REST_MS,
  fitScale,
  followBy,
  growthFor,
  sheetHeight,
  type View,
  zoomAbout,
} from "./view";
import { clearCanvas } from "./wet-stroke";

export interface StageDom {
  readonly root: HTMLElement;
  readonly sheet: HTMLElement;
  readonly marks: HTMLElement;
  readonly world: HTMLElement;
  readonly inks: HTMLElement;
  readonly wet: HTMLCanvasElement;
  readonly front: HTMLElement;
  readonly overlay: HTMLCanvasElement;
  readonly notes: HTMLElement;
  /** Read out, not seen. */
  readonly spoken: HTMLElement;
}

export interface StageInput extends SurfaceEvents {
  readonly writable: boolean;
  readonly tools: ToolState;
  readonly peers: readonly PagePeer[];
  readonly railSide: "left" | "right";
  readonly native: NativeWetInk | null;
  readonly holes: readonly WetInkRect[];
  readonly clipboard: PageClipboard | null;
  /** Whether a key that came from there is the page's; without it one from nowhere is. */
  readonly isMine?: (target: EventTarget | null) => boolean;
  /** The paper drawn: at least down to the end of the window. */
  readonly onSheet: (height: number) => void;
}

interface Motion {
  /** Moves the view; answers whether it goes on. */
  step(now: number): boolean;
}

const ZOOM_REST_MS = 140;
/** Time in a frame for tiles nobody sees yet. */
const SPARE_MS = 5;
const FAR = 1e7;
/** Somebody who opens a page by a press may press twice, as one does with files: so long the second one still comes. */
const OPENING_MS = 600;
/** The longest such a press lasts, and how far its tip slips, in screen pixels. */
const PRESS_MS = 400;
const PRESS_SLIP = 3;

const easeOut = (t: number) => 1 - (1 - t) ** 3;

/**
 * Everything on the screen of a page: the view, the ink in its layers, the selection. It draws, keeps up with the
 * model and applies acts to it; what pointers mean is decided in `pointer-input.ts`.
 */
export class Stage {
  view: View = { scale: 1, x: 0, y: 0 };
  width = 0;
  height = 0;
  ratio = 1;
  layout: PageLayout;
  /** Boxes of the strokes on the page. */
  readonly strokes = new GridIndex();
  selected: ReadonlySet<string> = new Set();
  /** What is held on the page. The stage alone owns it: see {@link hold} and {@link endGesture}. */
  private held: Gesture | null = null;
  private readonly openedAt = performance.now();
  /** When what is or was held last began. */
  private heldAt = 0;
  /** Whether a pen hovers: answered by the pointer input. */
  penNear: () => boolean = () => false;

  readonly roomHandle: RoomHandle;
  readonly keyboard: KeyboardRoom;

  private model: PageModel;
  private leaveModel: () => void;
  private readonly inkLayer: InkLayer;
  private readonly markLayer: InkLayer;
  private readonly wetCtx: Ctx | null;
  private readonly overlayCtx: Ctx | null;
  private readonly peerNotes: PeerNotes;
  /** What stands for a stroke while the eraser is down. */
  private rests = new Map<string, readonly PlacedStroke[]>();
  private lifted: ReadonlySet<string> = new Set();
  private liftedLayers: InkLayer[] = [];
  private liftedWidths = new Map<HTMLElement, string>();
  private colours = new Map<string, string>();
  private frame = 0;
  private motion: Motion | null = null;
  private zoomRest = 0;
  private zooming = false;
  private stillTimer = 0;
  private followTimer = 0;
  private followFrom: number | null = null;
  private wetClear = 0;
  private resizeWaits = false;
  private fitWaits = false;
  private waiting: {
    readonly act: () => void;
    readonly still: () => boolean;
    readonly ended: (done: boolean) => void;
  }[] = [];
  private toldKind: SurfaceGesture | null = null;
  private toldWriting = false;
  private leaveNative: (() => void) | undefined;
  private drawnOverlay = false;
  private toldView = "";
  private toldBounds = "";
  private toldSheet = 0;
  private toldNative = "";
  private readonly reduced: MediaQueryList | null;

  constructor(
    readonly dom: StageDom,
    model: PageModel,
    public input: StageInput,
  ) {
    this.model = model;
    this.layout = new PageLayout(model.doc);
    this.markLayer = new InkLayer(dom.marks, this.source(true, false));
    this.inkLayer = new InkLayer(dom.inks, this.source(false, false));
    // The browser may show this canvas ahead of the page (KB/AD-7).
    this.wetCtx = dom.wet.getContext("2d", { desynchronized: true });
    this.overlayCtx = dom.overlay.getContext("2d");
    this.peerNotes = new PeerNotes(dom.notes, this);
    this.roomHandle = new RoomHandle(this);
    this.keyboard = new KeyboardRoom(this);
    this.reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)") ?? null;
    this.leaveModel = this.follows(model);
    this.leaveNative = input.native?.subscribe(() => this.nativeChanged());
    this.indexAll();
    this.resize();
  }

  /** Always told of the page as it is by now: somebody who heard of a change earlier may have made another one at once. */
  private follows(model: PageModel): () => void {
    return model.subscribe((change) => this.changed({ ...change, doc: model.doc }));
  }

  close(): void {
    this.dropWaiting();
    this.endGesture("overtaken");
    this.leaveModel();
    this.leaveNative?.();
    cancelAnimationFrame(this.frame);
    cancelAnimationFrame(this.wetClear);
    window.clearTimeout(this.zoomRest);
    window.clearTimeout(this.stillTimer);
    window.clearTimeout(this.followTimer);
    this.peerNotes.close();
    this.roomHandle.remove();
    this.inkLayer.remove();
    this.markLayer.remove();
    this.input.native?.release();
  }

  // --- what the host gives -------------------------------------------------------------------

  setModel(model: PageModel): void {
    if (model === this.model) {
      return;
    }
    // What was to come onto the page left behind does not; ink under the pen is that page's still.
    this.dropWaiting();
    this.endGesture("overtaken");
    this.keyboard.forget();
    this.leaveModel();
    this.model = model;
    this.leaveModel = this.follows(model);
    this.layout = new PageLayout(model.doc);
    this.stopMotion();
    this.indexAll();
    this.select([]);
    this.invalidateAll();
    this.view = clampView(
      { scale: fitScale(this.width, model.doc.meta.width), x: 0, y: 0 },
      this.extent(),
    );
    this.schedule();
  }

  /** The page itself, for telling one from another. */
  get page(): PageModel {
    return this.model;
  }

  setInput(input: StageInput): void {
    const before = this.input;
    this.input = input;
    if (before.clipboard?.scope !== input.clipboard?.scope) {
      // Another account has the page: what was asked for under the one before is not for it (INV-2).
      this.dropWaiting();
    }
    if (before.native !== input.native) {
      this.leaveNative?.();
      before.native?.release();
      this.leaveNative = input.native?.subscribe(() => this.nativeChanged());
      this.toldNative = "";
      this.held?.nativeGone();
    }
    const other = before.tools.tool !== input.tools.tool;
    if (this.held?.holder.by === "keys" && (other || !input.writable)) {
      // The keys are for something else now, or for nothing.
      this.endGesture("cancel");
    }
    if (other) {
      this.stopFollow();
      const keeps = ["lasso", "text", "picture"].includes(input.tools.tool);
      if (!keeps && this.selected.size > 0) {
        this.select([]);
      }
    }
    if (before.peers !== input.peers) {
      this.peerNotes.update(input.peers);
    }
    if (
      before.tools !== input.tools ||
      before.native !== input.native ||
      before.writable !== input.writable
    ) {
      // At once: the next stroke may come before the next frame.
      this.tellNative();
    }
    this.schedule();
  }

  /** The paper changed between light and dark, or the inks did. */
  recolour(): void {
    const before = [...this.colours];
    this.colours.clear();
    if (before.some(([name, value]) => this.colour(name) !== value)) {
      this.invalidateAll();
      this.redrawOverlay();
    }
  }

  resize(): void {
    if (this.held) {
      // Nothing may move under a touching pen; it waits for the end of the gesture (design §1).
      this.resizeWaits = true;
      return;
    }
    this.resizeWaits = false;
    const { root, wet, overlay } = this.dom;
    const width = root.clientWidth;
    const height = root.clientHeight;
    const ratio = Math.min(3, window.devicePixelRatio || 1);
    if (width === this.width && height === this.height && ratio === this.ratio) {
      return;
    }
    const first = this.width === 0;
    const before = this.extent();
    const percent = first ? 1 : this.view.scale / fitScale(before.width, before.pageWidth);
    const seen = before.width / this.view.scale;
    const room = before.pageWidth - seen;
    const across = room > 0 ? this.view.x / room : 0;
    // A turned device shows the same middle; a window that only became lower, for a keyboard, the same top.
    const turned = !first && width !== this.width;
    const middle = this.view.y + this.height / 2 / this.view.scale;
    this.width = width;
    this.height = height;
    this.ratio = ratio;
    for (const canvas of [wet, overlay]) {
      canvas.width = Math.round(width * ratio);
      canvas.height = Math.round(height * ratio);
      // Its own size, not the box's: that may end between two pixels, and the ink would be stretched.
      canvas.style.width = `${canvas.width / ratio}px`;
      canvas.style.height = `${canvas.height / ratio}px`;
    }
    const extent = this.extent();
    const scale = clampScale(fitScale(width, extent.pageWidth) * percent, extent);
    const x = (extent.pageWidth - width / scale) * across;
    const y = turned ? middle - height / 2 / scale : this.view.y;
    this.view = clampView({ scale, x, y }, extent);
    this.motion = null;
    this.drawnOverlay = true;
    this.schedule();
  }

  // --- the view ------------------------------------------------------------------------------

  get fit(): number {
    return fitScale(this.width, this.layout.doc.meta.width);
  }

  extent(): Extent {
    return {
      width: this.width,
      height: this.height,
      pageWidth: this.layout.doc.meta.width,
      pageHeight: this.layout.height,
    };
  }

  toPage(px: number, py: number): { x: number; y: number } {
    return { x: this.view.x + px / this.view.scale, y: this.view.y + py / this.view.scale };
  }

  local(clientX: number, clientY: number): { x: number; y: number } {
    const box = this.dom.root.getBoundingClientRect();
    return { x: clientX - box.left, y: clientY - box.top };
  }

  setView(view: View): void {
    if (view.scale !== this.view.scale) {
      this.zooming = true;
      window.clearTimeout(this.zoomRest);
      this.zoomRest = window.setTimeout(() => {
        this.zooming = false;
        this.schedule();
      }, ZOOM_REST_MS);
    }
    this.view = view;
    this.schedule();
  }

  /** Puts the view where it may rest, with a short move unless the person wants none. */
  settleView(ms = 200): void {
    this.moveTo(clampView(this.view, this.extent()), ms);
  }

  zoomTo(scale: number, px = this.width / 2, py = this.height / 2): void {
    if (this.held) {
      return;
    }
    this.stopMotion();
    this.keyboard.forget();
    const extent = this.extent();
    this.setView(clampView(zoomAbout(this.view, clampScale(scale, extent), px, py), extent));
  }

  fitWidth(): void {
    this.zoomTo(this.fit);
  }

  scrollBy(dx: number, dy: number): void {
    if (this.held) {
      return;
    }
    this.stopMotion();
    this.keyboard.forget();
    const { scale, x, y } = this.view;
    this.setView(clampView({ scale, x: x + dx / scale, y: y + dy / scale }, this.extent()));
  }

  scrollToElement(id: string): void {
    const box = this.boxOf(id);
    if (!box || this.held) {
      return;
    }
    const middle = (box.y0 + box.y1) / 2 - this.height / 2 / this.view.scale;
    const across = (box.x0 + box.x1) / 2 - this.width / 2 / this.view.scale;
    this.stopFollow();
    this.keyboard.forget();
    this.moveTo(clampView({ scale: this.view.scale, x: across, y: middle }, this.extent()), 200);
  }

  /** The caret stands there on the screen: it stays in sight. */
  keepInSight(caret: ScreenPlace): void {
    this.keyboard.show(caret);
  }

  /** The window changed, with an on-screen keyboard or without. Answers whether the caret is still to be shown. */
  windowResized(): boolean {
    this.resize();
    return this.keyboard.resized();
  }

  /** Shows a height of the page that a gesture without a pointer works at. */
  showRow(y: number): void {
    const { scale, x, y: top } = this.view;
    const margin = 60 / scale;
    const below = top + this.height / scale - margin;
    const to = y < top + margin ? y - margin : y > below ? top + y - below : top;
    if (to !== top) {
      this.setView(clampView({ scale, x, y: to }, this.extent()));
    }
  }

  moveTo(to: View, ms: number): void {
    const from = this.view;
    this.motion = null;
    if (ms === 0 || this.reduced?.matches) {
      this.setView(to);
      return;
    }
    if (to.x === from.x && to.y === from.y && to.scale === from.scale) {
      return;
    }
    const start = performance.now();
    this.motion = {
      step: (now) => {
        const t = Math.min(1, Math.max(0, (now - start) / ms));
        const k = easeOut(t);
        this.setView({
          scale: from.scale + (to.scale - from.scale) * k,
          x: from.x + (to.x - from.x) * k,
          y: from.y + (to.y - from.y) * k,
        });
        return t < 1;
      },
    };
    this.schedule();
  }

  /** Lets the page run on after a finger let go, `vx`, `vy` in pixels per millisecond. */
  coast(vx: number, vy: number): void {
    if (this.reduced?.matches || Math.hypot(vx, vy) < 0.08) {
      this.settleView();
      return;
    }
    let last = performance.now();
    let speedX = vx;
    let speedY = vy;
    this.motion = {
      step: (now) => {
        const ms = Math.min(48, Math.max(0, now - last));
        last = now;
        const { scale, x, y } = this.view;
        const next = { scale, x: x - (speedX * ms) / scale, y: y - (speedY * ms) / scale };
        const held = clampView(next, this.extent());
        this.setView(held);
        const slower = Math.exp(-ms / 325);
        speedX = Math.abs(held.x - next.x) > 1e-6 ? 0 : speedX * slower;
        speedY = Math.abs(held.y - next.y) > 1e-6 ? 0 : speedY * slower;
        return Math.hypot(speedX, speedY) > 0.02;
      },
    };
    this.schedule();
  }

  /** The person wants nothing to move by itself. */
  get calm(): boolean {
    return this.reduced?.matches ?? false;
  }

  /** Any input stops what moves by itself, where it is. */
  stopMotion(): void {
    this.motion = null;
    this.stopFollow();
  }

  // --- moving up at the bottom -----------------------------------------------------------------

  /** After writing that reached down to page height `y`. */
  followAfter(y: number): void {
    this.followFrom = this.input.tools.follow ? y : null;
    this.restartFollow();
  }

  /** The pen left: from now on it rests. */
  restartFollow(): void {
    window.clearTimeout(this.followTimer);
    if (this.followFrom !== null) {
      this.followTimer = window.setTimeout(() => this.follow(), FOLLOW_REST_MS);
    }
  }

  private follow(): void {
    if (this.followFrom === null || this.held) {
      return;
    }
    if (this.penNear()) {
      // A hovering pen is about to write. Not every device says when it leaves, so ask again.
      this.restartFollow();
      return;
    }
    const by = followBy(this.view, this.height, this.followFrom);
    this.followFrom = null;
    if (by > 0) {
      const { scale, x, y } = this.view;
      this.moveTo(clampView({ scale, x, y: y + by }, this.extent()), FOLLOW_MOVE_MS);
    }
  }

  stopFollow(): void {
    window.clearTimeout(this.followTimer);
    this.followFrom = null;
  }

  // --- gestures --------------------------------------------------------------------------------

  get gesture(): Gesture | null {
    return this.held;
  }

  /**
   * Does something that must not happen under the hand: now, or when it lets go. `still` is asked at that very moment, and it
   * is dropped with the page or the account it was meant for. Answers whether it was done, once that is known.
   */
  whenFree(act: () => void, still: () => boolean): Promise<boolean> {
    return new Promise((ended) => {
      this.waiting.push({ act, still, ended });
      this.runWaiting();
    });
  }

  private dropWaiting(): void {
    for (const { ended } of this.waiting.splice(0)) ended(false);
  }

  private runWaiting(): void {
    // One of them may let somebody begin a gesture: the rest waits for that one.
    while (!this.held) {
      const next = this.waiting.shift();
      if (!next) {
        return;
      }
      let done = false;
      try {
        if (next.still()) {
          next.act();
          done = true;
        }
      } catch (error: unknown) {
        // The others that wait have nothing to do with it.
        logFailure("keeperbook.waiting")(error);
      }
      next.ended(done);
    }
  }

  /**
   * Takes hold of something at a place of the surface. Only one thing is held at a time: what was held before is overtaken.
   * Whatever the gesture is measured in is frozen here.
   */
  hold<G extends Gesture>(
    at: { readonly x: number; readonly y: number },
    make: (frame: Frame) => G,
  ): G {
    // Somebody who hears of the end may begin another at once; that one is overtaken as well.
    while (this.held) {
      this.endGesture("overtaken");
    }
    this.stopMotion();
    this.keyboard.forget();
    this.roomHandle.hide();
    const { y } = this.toPage(at.x, at.y);
    const gesture = make(new Frame(this.view, this.layout.doc.meta.width, this.layout, y));
    this.held = gesture;
    this.heldAt = performance.now();
    gesture.open();
    this.redrawOverlay();
    this.tellHeld();
    return gesture;
  }

  /**
   * The one way a gesture ends, whoever ends it. First nobody holds it any more, then everything it showed, lifted or rubbed out
   * on the screen is put back and the view is where it belongs. Only then does its result, if there is one, go onto the page and
   * is anybody told: whoever does something at that word finds a stage at rest. Answers whether there was a gesture.
   */
  endGesture(how: Ending): boolean {
    const gesture = this.held;
    if (!gesture) {
      return false;
    }
    this.held = null;
    const counts = how === "commit" || (how === "overtaken" && gesture.lasting);
    let act: (() => void) | null = null;
    try {
      act = gesture.close(counts);
    } finally {
      this.putBack(gesture, how, counts);
      try {
        act?.();
      } finally {
        gesture.done();
        this.tellHeld();
        this.runWaiting();
        if (!this.held && !this.motion) {
          // Rows may have gone while the view was held.
          this.settleView();
        }
        this.redrawOverlay();
      }
    }
    return true;
  }

  private putBack(gesture: Gesture, how: Ending, counts: boolean): void {
    this.drop();
    this.clearRests();
    if (gesture.movesView && !counts) {
      if (how === "cancel") {
        this.motion = null;
        this.setView(clampView(gesture.frame.before, this.extent()));
      } else {
        this.settleView();
      }
    }
    // What waited for the hand to let go.
    if (this.resizeWaits) {
      this.resize();
    }
    if (this.fitWaits) {
      this.fitPaper();
    }
  }

  /** Tells what is held now, if that is news. Whoever hears it may change it, so each word is of that very moment. */
  tellHeld(): void {
    const kind = this.held?.kind ?? null;
    if (kind !== this.toldKind) {
      this.toldKind = kind;
      this.input.onGesture?.(kind);
    }
    const writing = this.held?.writes ?? false;
    if (writing !== this.toldWriting) {
      this.toldWriting = writing;
      this.input.onWriting?.(writing);
    }
  }

  /** Another width of paper: fitted once, at the same height (design §3). */
  private fitPaper(): void {
    this.fitWaits = this.held !== null;
    if (!this.fitWaits) {
      const { y } = this.view;
      this.motion = null;
      this.setView(clampView({ scale: this.fit, x: 0, y }, this.extent()));
    }
  }

  say(words: string): void {
    (this.input.onSay ?? toast)(words);
  }

  // --- the model -------------------------------------------------------------------------------

  get doc() {
    return this.layout.doc;
  }

  /**
   * Applies one act; answers whether the page took it. What was `begun` while one could still write is not lost with that right:
   * then it is `"kept"`, on this device alone (INV-1).
   */
  apply(ops: PageOp | readonly PageOp[], begun = false): "taken" | "kept" | null {
    let outcome: "taken" | "kept" | null = this.model.apply(ops).length > 0 ? "taken" : null;
    if (outcome === null && begun && (this.model.keep?.(ops).length ?? 0) > 0) {
      outcome = "kept";
    }
    if (this.model.doc !== this.layout.doc) {
      this.changed({
        doc: this.model.doc,
        touched: null,
        bandsChanged: true,
        origin: "local",
      });
    }
    return outcome;
  }

  undo(): void {
    if (!this.held && this.model.canUndo) {
      this.stopMotion();
      this.model.undo();
    }
  }

  redo(): void {
    if (!this.held && this.model.canRedo) {
      this.stopMotion();
      this.model.redo();
    }
  }

  /**
   * Puts elements on the page as one act, together with the rows they need: the paper shown may be longer than the page, and
   * the page grows before one reaches its end. `width`: the paper they were made on; if it became narrower and they stand
   * beyond that, the page keeps the old width for them. Answers them as the page has them, `null` when it took none.
   */
  put(
    loose: readonly LooseElement[],
    kind: "add" | "replace",
    { begun = false, width = 0 }: { readonly begun?: boolean; readonly width?: number } = {},
  ): { readonly elements: readonly PageElement[]; readonly kept: boolean } | null {
    if (begun && kind === "add" && loose.every(({ element }) => this.isOpeningPress(element))) {
      return null;
    }
    // Beyond the last row a place is told from that row; the model finds the band that comes with this act.
    const elements = loose.map(({ element, y }) => settle(this.layout, element, y));
    const height = this.measure();
    let box = EMPTY_BOX;
    for (const element of elements) {
      const own = element.type === "text" ? height(element.id) : undefined;
      box = unionBox(box, this.layout.box(element, own));
    }
    const { bands, meta } = this.layout.doc;
    const count = growthFor(box.y1, bands.length);
    const ops: PageOp[] = count > 0 ? [{ kind: "room", before: null, count }] : [];
    const widens = width > meta.width && box.x1 > meta.width;
    if (widens) {
      ops.push({ kind: "meta", meta: { width } });
    }
    const outcome = this.apply([...ops, { kind, elements }], begun);
    const now = elements.flatMap((element) => this.layout.doc.elements.get(element.id) ?? []);
    if (outcome === null || now.length === 0) {
      return null;
    }
    if (widens) {
      this.say("Kept the board wide to show all your work.");
    }
    return { elements: now, kept: outcome === "kept" };
  }

  /**
   * Whether what was just written is only the second press of a double click or a double tap that opened this page: a dot, made
   * right after the page came. Whoever begins to write at once moves, and loses nothing.
   */
  private isOpeningPress(element: PageElement): boolean {
    if (
      element.type !== "stroke" ||
      this.heldAt - this.openedAt >= OPENING_MS ||
      performance.now() - this.heldAt >= PRESS_MS
    ) {
      return false;
    }
    // Tenths of a unit from the first point.
    const slip = (PRESS_SLIP * 10) / this.view.scale;
    return element.points.every(
      (_, i, all) => i % 2 === 1 || Math.hypot(all[i], all[i + 1]) <= slip,
    );
  }

  private changed(change: PageChange): void {
    const before = this.layout;
    const now = new PageLayout(change.doc, before);
    this.layout = now;
    const old = before.doc.bands;
    const bands = change.doc.bands;
    let first = 0;
    if (old === bands) {
      first = bands.length;
    } else {
      while (first < bands.length && first < old.length && bands[first].id === old[first].id) {
        first += 1;
      }
      if (first < old.length) {
        this.keepInPlace(before, now, first, change.origin);
      }
      this.keyboard.follow(before, now);
      this.shiftRests(before);
    }
    const by = this.held?.frame.follow(before, now) ?? 0;
    if (this.held && !this.held.movesView) {
      // What the hand works at stays under it.
      this.view = { ...this.view, y: this.view.y + by };
    }
    if (change.doc.meta.width !== before.doc.meta.width) {
      this.fitPaper();
    }
    if (change.touched === null) {
      this.indexAll();
      this.invalidateAll();
    } else {
      if (old !== bands && first < old.length) {
        this.moveRows(first, before);
      }
      this.takeTouched(change.touched);
    }
    if (this.held && !this.held.changed(change, by)) {
      this.endGesture("overtaken");
    }
    this.selectionChanged(change, before);
    this.peerNotes.changed(change.touched);
    if (!this.held) {
      this.view = this.motion ? this.view : clampView(this.view, this.extent());
    }
    this.redrawOverlay();
  }

  /** Rows that came or went above keep what one looks at where it is. Under a hand its own frame decides. */
  private keepInPlace(
    before: PageLayout,
    now: PageLayout,
    first: number,
    origin: PageChange["origin"],
  ): void {
    if (this.held && !this.held.movesView) {
      return;
    }
    const own = origin === "local" || origin === "undo";
    if (own && !this.held && first * BAND_HEIGHT >= this.view.y) {
      return;
    }
    const by = new Place(before, this.view.y).follow(before, now);
    if (by !== 0) {
      this.view = { ...this.view, y: this.view.y + by };
      this.motion = null;
    }
  }

  private moveRows(first: number, before: PageLayout): void {
    let top = FAR;
    for (const element of this.layout.doc.elements.values()) {
      if (element.type !== "stroke" || before.top(element.band) === this.layout.top(element.band)) {
        continue;
      }
      const old = this.strokes.box(element.id);
      const box = this.layout.box(element);
      top = Math.min(top, box.y0, old?.y0 ?? FAR);
      this.strokes.set(element.id, box);
    }
    if (top < FAR) {
      this.invalidate({ x0: -FAR, y0: Math.min(top, first * BAND_HEIGHT), x1: FAR, y1: FAR });
    }
  }

  private takeTouched(touched: ReadonlySet<string>): void {
    for (const id of touched) {
      const old = this.strokes.box(id);
      const element = this.layout.doc.elements.get(id);
      if (element?.type !== "stroke") {
        if (old) {
          this.strokes.delete(id);
          this.invalidate(old);
        }
        continue;
      }
      const box = this.layout.box(element);
      this.strokes.set(id, box);
      if (old) {
        this.invalidate(unionBox(old, box));
        continue;
      }
      if (this.onTop(element, box)) {
        // The common case, a new stroke: only it is drawn.
        this.layerOf(element).add(this.placedStroke(element, box));
      } else {
        this.invalidate(box);
      }
    }
  }

  private layerOf(stroke: StrokeElement): InkLayer {
    return stroke.kind === "marker" ? this.markLayer : this.inkLayer;
  }

  /** Whether nothing of another colour that lies later in the file crosses this stroke. */
  private onTop(stroke: StrokeElement, box: Box): boolean {
    for (const id of this.strokes.query(box)) {
      const other = this.layout.doc.elements.get(id);
      if (
        other?.type === "stroke" &&
        other.ink !== stroke.ink &&
        (other.kind === "marker") === (stroke.kind === "marker") &&
        this.layout.place(id) > this.layout.place(stroke.id)
      ) {
        return false;
      }
    }
    return true;
  }

  private placedStroke(stroke: StrokeElement, box: Box): PlacedStroke {
    return { stroke, x: stroke.x, y: this.layout.top(stroke.band) + stroke.y, box };
  }

  private indexAll(): void {
    this.strokes.clear();
    for (const element of this.layout.doc.elements.values()) {
      if (element.type === "stroke") {
        this.strokes.set(element.id, this.layout.box(element));
      }
    }
  }

  private source(marks: boolean, lifted: boolean): InkSource {
    return {
      colour: (ink) => this.colour(ink),
      strokesIn: (area) => {
        const found: { place: number; placed: PlacedStroke }[] = [];
        for (const id of this.strokes.query(area)) {
          const element = this.layout.doc.elements.get(id);
          if (
            element?.type !== "stroke" ||
            (element.kind === "marker") !== marks ||
            this.lifted.has(id) !== lifted
          ) {
            continue;
          }
          const place = this.layout.place(id);
          const rests = this.rests.get(id);
          if (rests) {
            for (const placed of rests) {
              found.push({ place, placed });
            }
            continue;
          }
          const box = this.strokes.box(id) ?? EMPTY_BOX;
          found.push({ place, placed: this.placedStroke(element, box) });
        }
        return found.sort((a, b) => a.place - b.place).map((f) => f.placed);
      },
    };
  }

  // --- strokes under the eraser ------------------------------------------------------------------

  restsOf(id: string): readonly PlacedStroke[] | undefined {
    return this.rests.get(id);
  }

  /** Rests are counted from the top of the page, so they move with their stroke's band. */
  private shiftRests(before: PageLayout): void {
    for (const [id, rests] of this.rests) {
      const stroke = this.layout.doc.elements.get(id);
      const by = stroke ? this.layout.top(stroke.band) - before.top(stroke.band) : 0;
      if (by !== 0) {
        this.rests.set(
          id,
          rests.map((r) => ({ ...r, y: r.y + by, box: moveBox(r.box, 0, by) })),
        );
      }
    }
  }

  setRests(id: string, rests: readonly PlacedStroke[], stale: Box): void {
    this.rests.set(id, rests);
    this.invalidate(stale);
  }

  clearRest(id: string): void {
    const box = this.strokes.box(id);
    if (this.rests.delete(id) && box) {
      this.invalidate(box);
    }
  }

  clearRests(): void {
    for (const id of this.rests.keys()) {
      const box = this.strokes.box(id);
      if (box) {
        this.invalidate(box);
      }
    }
    this.rests.clear();
  }

  // --- things being dragged ------------------------------------------------------------------------

  /** Takes elements off the page into layers of their own, so that dragging them only moves these. */
  lift(ids: ReadonlySet<string>): void {
    this.drop();
    this.lifted = ids;
    this.invalidateIds(ids);
    this.liftedLayers = [
      new InkLayer(this.dom.marks, this.source(true, true)),
      new InkLayer(this.dom.inks, this.source(false, true)),
    ];
    this.schedule();
  }

  /** Shows the lifted elements scaled about `ox`, `oy` and moved by `dx`, `dy`. */
  carry(dx: number, dy: number, by = 1, ox = 0, oy = 0): void {
    for (const layer of this.liftedLayers) {
      layer.displace(ox * (1 - by) + dx, oy * (1 - by) + dy, by);
    }
    for (const [id, node] of this.nodes()) {
      const element = this.layout.doc.elements.get(id);
      if (!this.lifted.has(id) || !element || element.type === "stroke") {
        continue;
      }
      const y = this.layout.top(element.band) + element.y;
      const tx = (ox - element.x) * (1 - by) + dx;
      const ty = (oy - y) * (1 - by) + dy;
      if (!this.liftedWidths.has(node)) {
        this.liftedWidths.set(node, node.style.width);
      }
      node.style.transformOrigin = "0 0";
      if (element.type === "text") {
        // Words keep their size.
        node.style.transform = `translate(${tx}px, ${ty}px)`;
        if (by !== 1) {
          node.style.width = `${element.w * by}px`;
        }
      } else {
        node.style.transform = `translate(${tx}px, ${ty}px) scale(${by})`;
      }
    }
    this.redrawOverlay();
  }

  /** Puts lifted elements back where the page has them. */
  drop(): void {
    if (this.lifted.size === 0 && this.liftedLayers.length === 0) {
      return;
    }
    const ids = this.lifted;
    this.lifted = new Set();
    for (const layer of this.liftedLayers) {
      layer.remove();
    }
    this.liftedLayers = [];
    for (const [node, width] of this.liftedWidths) {
      node.style.transform = "";
      node.style.transformOrigin = "";
      node.style.width = width;
    }
    this.liftedWidths.clear();
    this.invalidateIds(ids);
    this.schedule();
  }

  private invalidateIds(ids: ReadonlySet<string>): void {
    let area = EMPTY_BOX;
    for (const id of ids) {
      area = unionBox(area, this.strokes.box(id) ?? EMPTY_BOX);
    }
    if (!isEmptyBox(area)) {
      this.invalidate(area);
    }
  }

  // --- text and pictures -----------------------------------------------------------------------------

  private nodes(): Map<string, HTMLElement> {
    const nodes = new Map<string, HTMLElement>();
    for (const layer of [this.dom.world, this.dom.front]) {
      for (const node of layer.querySelectorAll<HTMLElement>(`[${ELEMENT_ATTRIBUTE}]`)) {
        nodes.set(node.getAttribute(ELEMENT_ATTRIBUTE) ?? "", node);
      }
    }
    return nodes;
  }

  /** Heights of the text boxes as they are drawn. */
  heights(): ReadonlyMap<string, number> {
    const heights = new Map<string, number>();
    for (const [id, node] of this.nodes()) {
      if (node.offsetHeight > 0) {
        heights.set(id, node.offsetHeight);
      }
    }
    return heights;
  }

  /** The heights of text boxes for one operation: read once from the screen, and not at all when nobody asks. */
  private measure(): (id: string) => number | undefined {
    let all: ReadonlyMap<string, number> | null = null;
    return (id) => {
      all ??= this.heights();
      return all.get(id);
    };
  }

  boxOf(id: string, height = this.measure()): Box | null {
    const element = this.layout.doc.elements.get(id);
    if (!element) {
      return null;
    }
    if (element.type === "stroke") {
      return this.strokes.box(id) ?? null;
    }
    return this.layout.box(element, element.type === "text" ? height(id) : undefined);
  }

  /** Text boxes and pictures, in drawing order. */
  others(): { element: PageElement; box: Box }[] {
    const height = this.measure();
    const found: { element: PageElement; box: Box }[] = [];
    for (const element of this.layout.doc.elements.values()) {
      const box = element.type === "stroke" ? null : this.boxOf(element.id, height);
      if (box) {
        found.push({ element, box });
      }
    }
    return found;
  }

  /** Everything that stands on the page, for making room; a row with something keeper cannot read is full. */
  placed(): Placed[] {
    const height = this.measure();
    const all: Placed[] = [];
    for (const element of this.layout.doc.elements.values()) {
      const box = this.boxOf(element.id, height);
      if (box) {
        all.push({ id: element.id, row: this.layout.row(element.band) ?? 0, box });
      }
    }
    for (const band of this.layout.doc.unread) {
      const row = this.layout.row(band) ?? 0;
      const y0 = row * BAND_HEIGHT;
      const box = { x0: 0, y0, x1: this.layout.doc.meta.width, y1: y0 + BAND_HEIGHT };
      all.push({ id: "", row, box });
    }
    return all;
  }

  // --- the selection -----------------------------------------------------------------------------------

  select(ids: Iterable<string>): void {
    const next = new Set([...ids].filter((id) => this.layout.doc.elements.has(id)));
    if (next.size === this.selected.size && [...next].every((id) => this.selected.has(id))) {
      return;
    }
    if (this.held?.kind === "move" || this.held?.kind === "resize") {
      // Something else was chosen, so what is in the hand goes back.
      this.endGesture("cancel");
    }
    this.selected = next;
    this.input.onSelection?.([...next]);
    this.redrawOverlay();
  }

  private selectionChanged(change: PageChange, before: PageLayout): void {
    const { elements } = change.doc;
    const old = before.doc.elements;
    if (![...this.selected].some((id) => elements.get(id) !== old.get(id))) {
      return;
    }
    if (change.origin === "remote") {
      // What was chosen is not what is there now: "Delete" would take somebody else's work (design §4).
      this.select([]);
      this.input.onSelectionLost?.();
    } else if ([...this.selected].some((id) => !elements.has(id))) {
      this.select(this.selected);
    } else {
      this.redrawOverlay();
    }
  }

  selectionBox(): Box | null {
    return this.boxAround(this.selected);
  }

  boxAround(ids: Iterable<string>): Box | null {
    const height = this.measure();
    let box = EMPTY_BOX;
    for (const id of ids) {
      box = unionBox(box, this.boxOf(id, height) ?? EMPTY_BOX);
    }
    return isEmptyBox(box) ? null : box;
  }

  selectedLoose(): LooseElement[] {
    return this.looseOf(this.selected);
  }

  /** The elements in the order of the file, whatever the order asked in. */
  looseOf(ids: Iterable<string>): LooseElement[] {
    const wanted = new Set(ids);
    return [...this.layout.doc.elements.values()]
      .filter((element) => wanted.has(element.id))
      .map((element) => loosen(this.layout, element));
  }

  deleteSelection(): void {
    if (this.selected.size > 0 && this.input.writable && !this.held) {
      if (this.apply({ kind: "remove", ids: [...this.selected] }) === null) {
        return;
      }
      this.select([]);
      this.input.onTouch?.(null);
    }
  }

  recolourSelection(ink: InkName): void {
    const elements = recoloured(
      this.selectedLoose().map((l) => l.element),
      ink,
    );
    if (elements.length > 0 && this.input.writable && !this.held) {
      this.apply({ kind: "replace", elements });
      this.input.onTouch?.(elements[0].id);
    }
  }

  duplicateSelection(): void {
    this.paste(this.selectedLoose(), 1);
  }

  /** Puts copies `times` steps beside the originals and selects them. */
  paste(loose: readonly LooseElement[], times: number): void {
    this.pasteBy(loose, () => [20 * times, 40 * times]);
  }

  /** Puts copies from another page where one looks, and selects them; whether the page took them. */
  pasteHere(loose: readonly LooseElement[]): boolean {
    return this.pasteBy(loose, (box) => [0, this.view.y + 80 / this.view.scale - box.y0]);
  }

  private pasteBy(
    loose: readonly LooseElement[],
    step: (box: Box) => readonly [number, number],
  ): boolean {
    if (loose.length === 0 || !this.input.writable || this.held) {
      return false;
    }
    const height = this.measure();
    let box = EMPTY_BOX;
    for (const { element, y } of loose) {
      const own = this.layout.box(
        element,
        element.type === "text" ? height(element.id) : undefined,
      );
      const at = this.layout.top(element.band) + element.y;
      box = unionBox(box, { ...own, y0: own.y0 - at + y, y1: own.y1 - at + y });
    }
    const { width: own } = this.layout.doc.meta;
    // What came from a board and does not fit makes one of this page.
    const width = box.x1 - box.x0 > own ? BOARD_WIDTH : own;
    const [dx, dy] = heldStep(box, ...step(box), width);
    const put = this.put(renewed(moved(loose, dx, dy)), "add", { width });
    if (put) {
      this.select(put.elements.map((e) => e.id));
      this.input.onTouch?.(put.elements[0].id);
    }
    return put !== null;
  }

  // --- drawing --------------------------------------------------------------------------------------------

  /** Value of an ink on the paper as it is now; an ink nobody defined is drawn as `ink`. */
  colour(ink: string): string {
    const known = this.colours.get(ink);
    if (known !== undefined) {
      return known;
    }
    const style = getComputedStyle(this.dom.root);
    const read = (name: string) => style.getPropertyValue(`--kb-ink-${name}`).trim();
    const value = read(ink) || read("ink") || style.color || "currentColor";
    this.colours.set(ink, value);
    return value;
  }

  /** A colour of the paper's own, or keeper's token for it. */
  private paperColour(own: string, token: string): string {
    const style = getComputedStyle(this.dom.root);
    return style.getPropertyValue(own).trim() || style.getPropertyValue(token).trim() || "canvas";
  }

  get paper(): string {
    return this.paperColour("--kb-paper", "--background");
  }

  get warning(): string {
    return this.paperColour("--kb-warn", "--held");
  }

  private layers(): InkLayer[] {
    return [this.markLayer, this.inkLayer, ...this.liftedLayers];
  }

  private invalidate(area: Box): void {
    this.markLayer.invalidate(area);
    this.inkLayer.invalidate(area);
    this.schedule();
  }

  private invalidateAll(): void {
    for (const layer of this.layers()) {
      layer.invalidate(null);
    }
    this.schedule();
  }

  redrawOverlay(): void {
    this.drawnOverlay = true;
    this.schedule();
  }

  schedule(): void {
    if (this.frame === 0) {
      this.frame = requestAnimationFrame((now) => {
        this.frame = 0;
        this.draw(now);
      });
    }
  }

  private draw(now: number): void {
    if (this.motion && !this.motion.step(now)) {
      this.motion = null;
    }
    this.place();
    const port: Viewport = {
      view: this.view,
      width: this.width,
      height: this.height,
      ratio: this.ratio,
    };
    let left = false;
    const until = performance.now() + SPARE_MS;
    for (const layer of this.layers()) {
      layer.show(port, !this.zooming);
      left = layer.flush(until) || left;
    }
    if (this.drawnOverlay) {
      this.drawnOverlay = false;
      this.drawOverlay();
    }
    this.tell();
    if (left || this.motion) {
      this.schedule();
    }
  }

  /** Draws stale tiles in sight now, before the wet stroke goes. */
  flushNow(): void {
    for (const layer of this.layers()) {
      layer.flush();
    }
  }

  private place(): void {
    const { view, dom } = this;
    const key = `${view.scale}|${view.x}|${view.y}|${this.ratio}`;
    const height = sheetHeight(this.extent(), view.scale);
    if (height !== this.toldSheet) {
      this.toldSheet = height;
      dom.sheet.style.height = `${height}px`;
      this.input.onSheet(height);
    }
    dom.sheet.style.width = `${this.layout.doc.meta.width}px`;
    if (dom.sheet.dataset.place === key) {
      return;
    }
    dom.sheet.dataset.place = key;
    const snap = (v: number) => Math.round(v * this.ratio) / this.ratio;
    const transform = `translate(${snap(-view.x * view.scale)}px,${snap(-view.y * view.scale)}px) scale(${view.scale})`;
    for (const node of [dom.sheet, dom.world, dom.front]) {
      node.style.transform = transform;
      // While it moves the page is a layer of its own; at rest it is drawn sharp again.
      node.style.willChange = "transform";
    }
    window.clearTimeout(this.stillTimer);
    this.stillTimer = window.setTimeout(() => {
      for (const node of [dom.sheet, dom.world, dom.front]) {
        node.style.willChange = "";
      }
      dom.sheet.style.setProperty("--kb-scale", String(this.view.scale));
    }, ZOOM_REST_MS);
    this.drawnOverlay = true;
  }

  private drawOverlay(): void {
    const ctx = this.overlayCtx;
    this.peerNotes.place();
    if (!ctx) {
      return;
    }
    clearCanvas(this.dom.overlay, ctx);
    const { view, ratio } = this;
    const s = view.scale * ratio;
    ctx.setTransform(s, 0, 0, s, -view.x * s, -view.y * s);
    const px = 1 / view.scale;
    ctx.save();
    if (!this.held?.paint(ctx, px)) {
      const box = this.selectionBox();
      if (box) {
        this.paintFrame(ctx, px, box);
      }
    }
    ctx.restore();
  }

  paintFrame(ctx: Ctx, px: number, box: Box): void {
    const frame = frameOf(box, this.view.scale);
    ctx.strokeStyle = this.colour("blue");
    ctx.lineWidth = 1.5 * px;
    ctx.setLineDash([5 * px, 4 * px]);
    ctx.strokeRect(frame.x0, frame.y0, frame.x1 - frame.x0, frame.y1 - frame.y0);
    ctx.setLineDash([]);
    if (!this.input.writable) {
      return;
    }
    ctx.fillStyle = this.paper;
    for (const [x, y] of cornersOf(frame)) {
      ctx.beginPath();
      ctx.arc(x, y, 6 * px, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();
    }
  }

  private tell(): void {
    const { view } = this;
    const fit = this.fit;
    const key = `${view.scale}|${view.x}|${view.y}|${fit}`;
    if (key !== this.toldView) {
      this.toldView = key;
      this.input.onView?.({ ...view, fit });
    }
    const box = this.held ? null : this.selectionBox();
    let bounds = null;
    if (box) {
      const frame = frameOf(box, view.scale);
      const root = this.dom.root.getBoundingClientRect();
      bounds = {
        x: root.left + (frame.x0 - view.x) * view.scale,
        y: root.top + (frame.y0 - view.y) * view.scale,
        width: (frame.x1 - frame.x0) * view.scale,
        height: (frame.y1 - frame.y0) * view.scale,
      };
    }
    const boundsKey = JSON.stringify(bounds);
    if (boundsKey !== this.toldBounds) {
      const first = this.toldBounds === "";
      this.toldBounds = boundsKey;
      if (!first || bounds) {
        this.input.onSelectionBounds?.(bounds);
      }
    }
    this.tellNative();
  }

  // --- the wet stroke -----------------------------------------------------------------------------------------

  /** Counts the strokes the canvas was opened for: only the last of them may clear it. */
  wetTurn = 0;

  /** The canvas for a stroke under way, cleared. */
  openWet(marker: boolean): Ctx | null {
    this.wetTurn += 1;
    cancelAnimationFrame(this.wetClear);
    clearCanvas(this.dom.wet, this.wetCtx);
    this.dom.wet.style.visibility = "";
    // A highlight lies on top until its place under the ink is drawn: only then translucent (design §2).
    this.dom.wet.style.opacity = marker ? "0.65" : "";
    return this.wetCtx;
  }

  /** The dry stroke is drawn: the wet one goes once that is on the screen, or both would miss one frame. */
  closeWet(turn: number, native: boolean, atOnce = false): void {
    if (native) {
      this.input.native?.dried();
    }
    if (turn !== this.wetTurn) {
      return;
    }
    this.dom.wet.style.visibility = "";
    cancelAnimationFrame(this.wetClear);
    if (atOnce) {
      clearCanvas(this.dom.wet, this.wetCtx);
      return;
    }
    this.wetClear = requestAnimationFrame(() => {
      this.wetClear = requestAnimationFrame(() => clearCanvas(this.dom.wet, this.wetCtx));
    });
  }

  /** The layer said something of itself, or lost its page: a stroke it was drawing goes on here (INV-4). */
  private nativeChanged(): void {
    if (this.input.native?.drawing !== true) {
      this.held?.nativeGone();
    }
  }

  private nativeStyle(): WetInkStyle {
    const { tools, writable, holes } = this.input;
    const root = this.dom.root.getBoundingClientRect();
    const marker = tools.tool === "marker";
    const preset = marker ? tools.marker : tools.pen;
    return {
      pen:
        writable && (marker || tools.tool === "pen")
          ? {
              color: this.hex(this.colour(preset.ink)),
              width: preset.width * this.view.scale,
              opacity: marker ? 0.65 : 1,
              pressed: !marker,
            }
          : null,
      area: { x: root.left, y: root.top, width: root.width, height: root.height },
      holes,
    };
  }

  /** Tells the native layer what the pen draws; never while it draws. */
  private tellNative(): void {
    const { native } = this.input;
    if (!native || this.held || document.visibilityState === "hidden") {
      return;
    }
    const style = this.nativeStyle();
    const key = JSON.stringify(style);
    if (key !== this.toldNative) {
      this.toldNative = key;
      native.setStyle(style);
    }
  }

  /** Whether the layer draws the stroke that begins now: it is up, it draws, and with this very pen. */
  nativeDraws(): boolean {
    const { native } = this.input;
    if (native?.drawing !== true) {
      return false;
    }
    const style = this.nativeStyle();
    return style.pen !== null && JSON.stringify(style) === this.toldNative;
  }

  /** The page is hidden: the native layer goes, and comes back with the page. */
  setHidden(hidden: boolean): void {
    if (hidden) {
      this.input.native?.release();
      this.toldNative = "";
    } else {
      this.schedule();
    }
  }

  /** Any CSS colour as `#rrggbb`: a canvas answers opaque colours in that form. */
  private hex(colour: string): string {
    const ctx = this.overlayCtx;
    if (!ctx || /^#[0-9a-f]{6}$/i.test(colour)) {
      return colour;
    }
    ctx.save();
    ctx.fillStyle = colour;
    const value = String(ctx.fillStyle);
    ctx.restore();
    return value;
  }
}
