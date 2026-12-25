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
}

/** What the surface tells its host while the person works. */
export interface SurfaceEvents {
  /** The pen (or finger, mouse) went down to write, and came up: the chrome hides and returns. */
  onWriting?(writing: boolean): void;
  /** The first pen event of this window: finger drawing is switched off. */
  onPenSeen?(): void;
  onSelection?(ids: readonly string[]): void;
  onView?(view: PageView): void;
  /** The element worked on last, for the others. */
  onTouch?(elementId: string | null): void;
  /** Tap of the text tool on free paper, in page units; the text layer puts a box there. */
  onPlaceText?(at: { readonly x: number; readonly y: number }): void;
}

/** What the host can ask of the surface. */
export interface SurfaceHandle {
  fitWidth(): void;
  zoomTo(scale: number): void;
  scrollToElement(id: string): void;
  select(ids: readonly string[]): void;
  /** Page units under a point of the screen (client coordinates). */
  toPage(clientX: number, clientY: number): { readonly x: number; readonly y: number };
}

export interface PageSurfaceProps extends SurfaceEvents {
  readonly model: PageModel;
  readonly writable: boolean;
  readonly tools: ToolState;
  readonly peers?: readonly PagePeer[];
  /** Text boxes and pictures: HTML drawn below the ink, moved with the page by the surface. */
  readonly children?: React.ReactNode;
}
