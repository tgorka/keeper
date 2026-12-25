import { BAND_HEIGHT } from "@/lib/keeperbook/types";

/** The part of a page on the screen: `x`, `y` are the page units at the surface's upper left corner. */
export interface View {
  readonly scale: number;
  readonly x: number;
  readonly y: number;
}

export interface Extent {
  /** The surface in CSS pixels. */
  readonly width: number;
  readonly height: number;
  /** The page in units. */
  readonly pageWidth: number;
  readonly pageHeight: number;
}

export const LEAST_ZOOM = 0.5;
export const MOST_ZOOM = 4;
export const ZOOM_STEP = 1.25;
/** Windows from this width on keep some desk on both sides of the page. */
const WIDE = 960;
const DESK = 16;
/** How far an enlarged page may be pushed beyond its edge, in pixels. */
const OVERRUN = 48;

export function fitScale(width: number, pageWidth: number): number {
  const free = width - (width >= WIDE ? 2 * DESK : 0);
  return free > 0 ? Math.min(1, free / pageWidth) : 1;
}

/** Height of the paper drawn: the page, or whole rows down to the end of the window. */
export function sheetHeight(extent: Extent, scale: number): number {
  const rows = Math.ceil(extent.height / scale / BAND_HEIGHT);
  return Math.max(extent.pageHeight, rows * BAND_HEIGHT);
}

export function clampScale(scale: number, extent: Extent): number {
  const fit = fitScale(extent.width, extent.pageWidth);
  return Math.max(fit * LEAST_ZOOM, Math.min(fit * MOST_ZOOM, scale));
}

/** The nearest view that shows the page as it may rest. */
export function clampView(view: View, extent: Extent): View {
  const scale = clampScale(view.scale, extent);
  const seen = extent.width / scale;
  const over = OVERRUN / scale;
  const x =
    extent.pageWidth <= seen
      ? (extent.pageWidth - seen) / 2
      : Math.max(-over, Math.min(extent.pageWidth - seen + over, view.x));
  const lowest = Math.max(0, sheetHeight(extent, scale) - extent.height / scale);
  return { scale, x, y: Math.max(0, Math.min(lowest, view.y)) };
}

/** Beyond its limits the page follows a finger at a third of the way. */
export function rubberView(view: View, extent: Extent): View {
  const rest = clampView(view, extent);
  const held = extent.pageWidth * rest.scale <= extent.width ? 0 : 1 / 3;
  return {
    scale: rest.scale,
    x: rest.x + (view.x - rest.x) * held,
    y: rest.y + (view.y - rest.y) / 3,
  };
}

/** The view after zooming so that the page unit under a point of the surface stays there. */
export function zoomAbout(view: View, scale: number, px: number, py: number): View {
  return {
    scale,
    x: view.x + px / view.scale - px / scale,
    y: view.y + py / view.scale - py / scale,
  };
}

/** Rest before the view moves up, how near the end one must write, and how far it goes. */
export const FOLLOW_REST_MS = 320;
export const FOLLOW_MOVE_MS = 160;
export const FOLLOW_EDGE = 80;
const FOLLOW_PART = 0.28;

/** Page units to move up after writing at height `y`, 0 when there is still room below. */
export function followBy(view: View, height: number, y: number): number {
  if ((y - view.y) * view.scale <= height - FOLLOW_EDGE) {
    return 0;
  }
  const rows = Math.round((height * FOLLOW_PART) / (BAND_HEIGHT * view.scale));
  return Math.max(1, rows) * BAND_HEIGHT;
}

/** Content nearer to the end than this makes the page grow by {@link GROW_ROWS}. */
const FREE_ROWS = 8;
const GROW_ROWS = 20;

/** Rows to add below when something reaches down to `bottom` on a page of `rows` rows. */
export function growthFor(bottom: number, rows: number): number {
  let more = 0;
  while ((rows + more) * BAND_HEIGHT - bottom < FREE_ROWS * BAND_HEIGHT) {
    more += GROW_ROWS;
  }
  return more;
}
