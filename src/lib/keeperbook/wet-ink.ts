/**
 * The wet stroke of a native layer (KB/AD-7, KB/AD-16). On Android a transparent surface in front of the
 * page draws the stroke while the pen is down; the same pen events reach the page, which builds the stroke, draws it
 * dry and then asks the layer to clear. Everywhere else `nativeWetInk()` answers `null` and the page draws the wet stroke.
 */

export interface WetInkStyle {
  /** `null`: the layer draws nothing (eraser, lasso, text, hand). */
  readonly pen: {
    /** `#rrggbb` as it is on the present paper. */
    readonly color: string;
    /** Width in CSS pixels at the present zoom, at full pressure factor 1. */
    readonly width: number;
    /** Below 1 all marks of one look lie in one flat layer: no darker crossing. */
    readonly opacity: number;
    /** Whether pressure changes the width; `false` for the highlighter, an even line. */
    readonly pressed: boolean;
  } | null;
  /** Where the layer may draw, in CSS pixels of the window. */
  readonly area: WetInkRect;
  /** Bars and menus over the page: a stroke that begins there is no ink. */
  readonly holes: readonly WetInkRect[];
}

export interface WetInkRect {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

export interface NativeWetInk {
  /**
   * Whether the layer draws this page's wet stroke now: it has confirmed that it is up, belongs to this page and has the last
   * style, one with a pen. Read at every pen down; while it is `false` the page draws the wet stroke itself.
   */
  readonly drawing: boolean;
  /**
   * Hears whenever `drawing` may have become another: the layer went away or came back, refused a style, or belongs to another
   * page now. The page draws on by itself when that happens under a stroke. Answers how to stop.
   */
  subscribe(listener: () => void): () => void;
  /** Sent when the tool, the zoom or the layout changes, never while the pen is down. */
  setStyle(style: WetInkStyle): void;
  /** The dry stroke is on the page's canvas: the layer clears once that frame is on the screen. */
  dried(): void;
  /**
   * The page shows something else in place of the running stroke, a recognised shape above all: the layer takes that stroke
   * away and draws no more of it. It draws again from the next pen down; until then the page draws what is to be seen.
   */
  hide(): void;
  /** The page is closed or hidden: the layer goes away. */
  release(): void;
}

/** The width factor for a pressure of 0..1 (0.5 where there is none). The native layer uses the same formula. */
export function pressureFactor(pressure: number): number {
  return 0.55 + 0.9 * Math.min(1, Math.max(0, pressure));
}
