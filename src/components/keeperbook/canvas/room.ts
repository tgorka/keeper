import type { Box } from "@/lib/keeperbook/ink/geometry";
import { BAND_HEIGHT } from "@/lib/keeperbook/types";

/** Something on the page as a room gesture sees it: the row it belongs to and what it covers. */
export interface Placed {
  readonly id: string;
  readonly row: number;
  readonly box: Box;
}

const crosses = (box: Box, y: number) => box.y0 < y && box.y1 > y;

/**
 * The row boundary a press at height `y` means: the nearest one, or the nearest clear one among it and its two
 * neighbours. The upper wins a tie.
 */
export function nearestCut(y: number, rows: number, placed: readonly Placed[]): number {
  const nearest = Math.max(0, Math.min(rows, Math.round(y / BAND_HEIGHT)));
  const cuts = [nearest, nearest - 1, nearest + 1]
    .filter((cut) => cut >= 0 && cut <= rows)
    .sort((a, b) => Math.abs(a * BAND_HEIGHT - y) - Math.abs(b * BAND_HEIGHT - y) || a - b);
  return cuts.find((cut) => !placed.some((p) => crosses(p.box, cut * BAND_HEIGHT))) ?? nearest;
}

/** How many rows directly above a boundary are free, one row of the page always staying. */
export function freeAbove(cut: number, rows: number, placed: readonly Placed[]): number {
  let first = Math.max(0, cut - rows + 1);
  for (const { row, box } of placed) {
    if (row < cut) {
      first = Math.max(first, row + 1);
    }
    if (box.y0 < cut * BAND_HEIGHT) {
      first = Math.max(first, Math.min(cut, Math.ceil(box.y1 / BAND_HEIGHT)));
    }
  }
  return cut - first;
}

export function crossing(cut: number, placed: readonly Placed[]): readonly Placed[] {
  return placed.filter((p) => crosses(p.box, cut * BAND_HEIGHT));
}

export interface RoomState {
  /** Rows shown: above 0 put in, below 0 taken out. */
  readonly rows: number;
  /** The hand asked for more empty rows than there are. */
  readonly blocked: boolean;
  readonly crosses: boolean;
}

export function roomLabel({ rows, blocked, crosses: over }: RoomState): string {
  if (blocked) {
    return "Only empty rows can be removed.";
  }
  if (rows === 0) {
    return "Release to cancel";
  }
  const count = Math.abs(rows);
  const text = `${rows > 0 ? "Add" : "Remove"} ${count} ${count === 1 ? "row" : "rows"}`;
  return over ? `${text} · Line crosses content` : text;
}
