/**
 * Which columns of Notes give way where there is no room for all of them.
 *
 * In the window this is what it always was: opening the assistant below
 * {@link DOCK_FOLDS_RAIL_BELOW_PX}, or resizing under it with the assistant open, folds the notes rail,
 * and the fold is remembered.
 *
 * In a box of its own (`src/lib/room/pane-width.tsx`) the pane may be narrower than the window ever is,
 * and there is no menu beside it. There the columns are held to their floors: the rail gives way first,
 * then the list, then the assistant, but never the one the person has just opened. What gave way comes
 * back when there is room again or the pane is left, and none of it is written down: a visit to a
 * narrow box does not fold the columns of the whole window.
 */
import { useContext, useLayoutEffect, useRef } from "react";
import { FOLD_STRIP } from "@/components/layout/fold-strip";
import { DOCK_FOLDS_RAIL_BELOW_PX } from "@/components/notes/notes-agent-dock";
import { columnMinWidth, type SurfaceColumnId } from "@/lib/column-widths";
import { PaneWidthContext, usePaneWidth } from "@/lib/room/pane-width";
import { type ColumnFold, columnFoldStore, useColumnFold } from "@/lib/stores/column-fold";

/** The columns of Notes, first the one that gives way first. */
const GIVES_WAY = ["notes-rail", "notes-list", "notes-agent"] as const;

/** One open panel's floor in a box (`PANEL_BOX_MIN_WIDTH_CLASS`): the note never gives way. */
export const NOTE_FLOOR_PX = 272;

/** The narrowest box Notes stands in with these columns folded. */
export function notesFloor(fold: ColumnFold): number {
  return GIVES_WAY.reduce(
    (sum, id) => sum + (fold[id] ? FOLD_STRIP.widthPx : columnMinWidth(id)),
    NOTE_FLOOR_PX,
  );
}

/**
 * The columns there is no room for: `fold` is what the person chose, `opened` the one they opened
 * last, which stays.
 */
export function notesAway(fold: ColumnFold, width: number, opened: SurfaceColumnId | null) {
  const away: SurfaceColumnId[] = [];
  let left = fold;
  for (const id of GIVES_WAY) {
    if (notesFloor(left) <= width) break;
    if (id === opened || left[id]) continue;
    left = { ...left, [id]: true };
    away.push(id);
  }
  return away;
}

export function useNotesRoom(): void {
  const boxed = useContext(PaneWidthContext) !== null;
  const width = usePaneWidth();
  const { columns: fold, away, opened, putAway, toggleColumn } = useColumnFold((state) => state);

  const before = useRef<{ dock: boolean; width: number } | null>(null);
  useLayoutEffect(() => {
    const last = before.current;
    before.current = { dock: fold["notes-agent"], width };
    if (boxed || last === null) return;
    const asked = (last.dock && !fold["notes-agent"]) || last.width !== width;
    if (asked && width < DOCK_FOLDS_RAIL_BELOW_PX && !fold["notes-agent"] && !fold["notes-rail"])
      toggleColumn("notes-rail");
  }, [boxed, width, fold, toggleColumn]);

  // Before the paint, so a narrow box never shows a frame of columns running out of it.
  useLayoutEffect(() => {
    if (!boxed) return;
    const chosen = { ...fold };
    for (const id of away) chosen[id] = false;
    const next = notesAway(chosen, width, opened);
    if (next.join() !== away.join()) putAway(next);
  }, [boxed, width, fold, away, opened, putAway]);

  useLayoutEffect(() => {
    if (boxed) return () => columnFoldStore.getState().putAway([]);
  }, [boxed]);
}
