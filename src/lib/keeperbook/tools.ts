import type { InkName, PageModel, PagePeer } from "./types";

/** The tools of the bar. `hand` moves the page with any pointer; `pointer` shows a place on a board. */
export type ToolId =
  | "pen"
  | "marker"
  | "eraser"
  | "lasso"
  | "text"
  | "picture"
  | "room"
  | "hand"
  | "pointer";

export interface PenPreset {
  readonly ink: InkName;
  /** Width in page units. */
  readonly width: number;
}

/** What the person holds; owned by the page's chrome, read by the surface. */
export interface ToolState {
  readonly tool: ToolId;
  readonly pen: PenPreset;
  readonly marker: PenPreset;
  /** `stroke` takes whole strokes, `part` only what the eraser touches, `mark` whole highlights. */
  readonly eraser: { readonly mode: "stroke" | "part" | "mark"; readonly width: number };
  /** A finger draws. Off from the first pen event of the device on, until the person says so (KB/AD-8). */
  readonly fingerDraws: boolean;
  /** Fingers and the palm do nothing on the paper; the pen and a mouse work as ever. Never together with `fingerDraws`. */
  readonly penOnly: boolean;
  /** Holding still at the end of a stroke makes a straight line, box, ellipse or arrow of it. */
  readonly shapeHold: boolean;
  /** Off: the view never moves by itself when one writes at the bottom. */
  readonly follow: boolean;
}

export interface PageView {
  /** Screen pixels (CSS) for one page unit. */
  readonly scale: number;
  /** Top left corner of the view in page units. */
  readonly x: number;
  readonly y: number;
  /** The scale of "Fit width": `scale / fit` is the percentage a person reads. */
  readonly fit: number;
}

/** What a pointer does on the page at the moment. */
export type SurfaceGesture =
  | "stroke"
  | "erase"
  | "lasso"
  | "move"
  | "resize"
  | "room"
  | "pointer"
  | "pan"
  | "zoom";

/** A box on the screen in client coordinates (CSS pixels of the window). */
export interface ScreenBox {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

/**
 * Text boxes and pictures carry their element's id in this attribute on their outermost node. The surface measures them by
 * it, moves them while they or the rows above them are dragged, and leaves a press on a text box to the box
 * while the text tool is in hand.
 */
export const ELEMENT_ATTRIBUTE = "data-element";

/** What the surface tells its host while the person works. */
export interface SurfaceEvents {
  /** The pen (or finger, mouse) went down to write, and came up: the chrome hides and returns. */
  onWriting?(writing: boolean): void;
  /** The first pen event of this window: finger drawing is switched off. */
  onPenSeen?(): void;
  onSelection?(ids: readonly string[]): void;
  /** Where the frame around the selection stands, whenever that changes; `null` without one and while it is dragged. */
  onSelectionBounds?(box: ScreenBox | null): void;
  /** Somebody else changed what was being dragged; their version stands and nothing is selected any more. */
  onSelectionLost?(): void;
  /**
   * Where on the screen (client coordinates) the pointer is that does something on the page: writes, rubs out, draws a loop,
   * places a box. Told before `onGesture` and with every move; palms, resting fingers and whoever only moves the page are not.
   */
  onNib?(at: { readonly x: number; readonly y: number }): void;
  /** A gesture began, or `null` when it ended. */
  onGesture?(gesture: SurfaceGesture | null): void;
  /** Rows that really came (above 0) or went (below 0) by a room gesture, to be announced. */
  onRoom?(rows: number): void;
  onView?(view: PageView): void;
  /** The element worked on last, for the others. */
  onTouch?(elementId: string | null): void;
  /** A short sentence for the person, to be shown as the page shows its hints. Without a listener keeper's own toast has it. */
  onSay?(words: string): void;
  /** A copy whose pictures are on their way to the page; settles with whether all of it came. */
  onComing?(all: Promise<boolean>): void;
  /** Tap of the text tool on free paper, in page units; the text layer puts a box there. */
  onPlaceText?(at: { readonly x: number; readonly y: number }): void;
}

/** What the host can ask of the surface. */
export interface SurfaceHandle {
  fitWidth(): void;
  zoomTo(scale: number): void;
  /** Moves the page by pixels of the screen, as a wheel does; nothing while something is held on it. */
  scrollBy(dx: number, dy: number): void;
  scrollToElement(id: string): void;
  select(ids: readonly string[]): void;
  /** Copies the selection 20 right and 40 down, with new ids, and selects the copies. */
  duplicateSelection(): void;
  deleteSelection(): void;
  recolourSelection(ink: InkName): void;
  /** Puts rows in at the top of the view, or takes empty ones out there (below 0); answers how many. */
  changeRows(rows: number): number;
  /** Ends a gesture as when the page is hidden: what was written counts. */
  finishGesture(): void;
  /** Ends a gesture as if it had not begun; `false` when there was none. For Escape, and for Back but under a pen. */
  cancelGesture(): boolean;
  /** Whether a pen lies on the paper with something under way: Android's Back waits for it to lift. */
  penIsDown(): boolean;
  /** Page units under a point of the screen (client coordinates). */
  toPage(clientX: number, clientY: number): { readonly x: number; readonly y: number };
}

export interface PageSurfaceProps extends SurfaceEvents {
  /** Whether a key that came from there is the page's, with the focus nowhere above all; without it one from nowhere is. */
  readonly isMine?: (target: EventTarget | null) => boolean;
  readonly model: PageModel;
  readonly writable: boolean;
  readonly tools: ToolState;
  readonly peers?: readonly PagePeer[];
  /** Side of the screen on which the tools stand; the label of a room gesture keeps to it. Left by default. */
  readonly railSide?: "left" | "right";
  /** Text boxes and pictures: HTML drawn below the ink, moved with the page by the surface. */
  readonly children?: React.ReactNode;
  /** HTML above the ink in the same page units: the text box being edited. */
  readonly front?: React.ReactNode;
}
