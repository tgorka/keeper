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
import { useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { FOLD_STRIP } from "@/components/layout/fold-strip";
import { DOCK_FOLDS_RAIL_BELOW_PX } from "@/components/notes/notes-agent-dock";
import { columnMinWidth, type SurfaceColumnId } from "@/lib/column-widths";
import { PaneWidthContext, usePaneWidth } from "@/lib/room/pane-width";
import { RoomContext } from "@/lib/room/room";
import { type ColumnFold, columnFoldStore, useColumnFold } from "@/lib/stores/column-fold";
import { usePanelsStore } from "@/lib/stores/panels";

/** The columns of Notes, first the one that gives way first. */
const GIVES_WAY = ["notes-rail", "notes-list", "notes-agent"] as const;

/** One open panel's floor in a box (`PANEL_BOX_MIN_WIDTH_CLASS`): the note never gives way. */
export const NOTE_FLOOR_PX = 272;

/** How wide Notes asks its room to be when two or more panels are open beside it. */
export const NOTES_SPLIT_NEED_PX = 840;

/** The narrowest box Notes stands in with these columns folded and `openPanels` panels open. */
export function notesFloor(fold: ColumnFold, openPanels = 1): number {
  return GIVES_WAY.reduce(
    (sum, id) => sum + (fold[id] ? FOLD_STRIP.widthPx : columnMinWidth(id)),
    Math.max(1, openPanels) * NOTE_FLOOR_PX,
  );
}

/**
 * The columns there is no room for: `fold` is what the person chose, `opened` the one they opened
 * last, which stays.
 */
export function notesAway(
  fold: ColumnFold,
  width: number,
  opened: SurfaceColumnId | null,
  openPanels = 1,
) {
  const away: SurfaceColumnId[] = [];
  let left = fold;
  for (const id of GIVES_WAY) {
    if (notesFloor(left, openPanels) <= width) break;
    if (id === opened || left[id]) continue;
    left = { ...left, [id]: true };
    away.push(id);
  }
  return away;
}

/** The window's rule: at every resize, and as the assistant is opened. */
function useWindowRoom(boxed: boolean): void {
  // As the person has it: one that a box put away does not count as opened when it comes back.
  const dockFolded = useColumnFold(
    ({ columns, away }) => columns["notes-agent"] && !away.includes("notes-agent"),
  );
  const wasFolded = useRef(dockFolded);
  useEffect(() => {
    const opened = wasFolded.current && !dockFolded;
    wasFolded.current = dockFolded;
    if (boxed || dockFolded) return;
    const makeRoom = () => {
      const fold = columnFoldStore.getState();
      if (window.innerWidth < DOCK_FOLDS_RAIL_BELOW_PX && !fold.columns["notes-rail"])
        fold.toggleColumn("notes-rail");
    };
    if (opened) makeRoom();
    window.addEventListener("resize", makeRoom);
    return () => window.removeEventListener("resize", makeRoom);
  }, [boxed, dockFolded]);
}

/**
 * The boxed Notes that says what gives way. The columns are one store for the document: were there two,
 * in boxes of different widths, each would undo the other's answer for ever.
 */
let decides: symbol | null = null;

function useBoxRoom(boxed: boolean): void {
  const width = usePaneWidth();
  const room = useContext(RoomContext);
  const faces = room?.size === "stone" ? room.faces : null;
  const { columns: fold, away, opened, putAway } = useColumnFold((state) => state);
  const openPanels = usePanelsStore((s) => s.panels.filter((panel) => !panel.folded).length);
  const [me] = useState(() => Symbol("notes"));

  // Before the paint, so a narrow box never shows a frame of columns running out of it.
  useLayoutEffect(() => {
    if (!boxed) return;
    decides ??= me;
    if (decides !== me) return;
    const chosen = { ...fold };
    for (const id of away) chosen[id] = false;
    let next: SurfaceColumnId[];
    if (faces !== null) {
      // Multi-stone layout: 3 stones keep all browser columns open; 2 stones (no `rail` face)
      // auto-fold `notes-rail` onto the `list` stone unless the person explicitly expanded it
      // (in which case `notes-list` folds away on that stone instead — never writing the fold
      // cookie and never oscillating with `need`).
      next = [];
      if (!("rail" in faces) && !chosen["notes-rail"] && !chosen["notes-list"]) {
        next.push(opened === "notes-rail" ? "notes-list" : "notes-rail");
      }
    } else {
      next = notesAway(chosen, width, opened, openPanels);
    }
    if (next.join() !== away.join()) putAway(next);
  }, [boxed, faces, width, fold, away, opened, openPanels, putAway, me]);

  useLayoutEffect(() => {
    if (!boxed) return;
    return () => {
      if (decides !== me) return;
      decides = null;
      // Told to all who follow the columns, so another boxed Notes takes over.
      columnFoldStore.getState().putAway([]);
    };
  }, [boxed, me]);
}

/** Asks the hosting room for wider stone / full screen when the assistant dock or 2+ panels are open. */
function useRoomNeed(): void {
  const room = useContext(RoomContext);
  const need = room?.need;
  // As the person chose it: an assistant put away temporarily by a narrow box still counts as
  // unfolded so the room requests 1136 px (full screen) without oscillating back to the stone.
  const dockOpen = useColumnFold(
    ({ columns, away }) => !(columns["notes-agent"] && !away.includes("notes-agent")),
  );
  const openPanels = usePanelsStore((s) => s.panels.filter((panel) => !panel.folded).length);

  useLayoutEffect(() => {
    if (need === undefined) return;
    need(dockOpen ? DOCK_FOLDS_RAIL_BELOW_PX : openPanels >= 2 ? NOTES_SPLIT_NEED_PX : 0);
  }, [need, dockOpen, openPanels]);
}

/** Draws nothing: a component of its own, so that a resize renders this and not all of Notes. */
export function NotesRoom() {
  const room = useContext(RoomContext);
  const boxed =
    useContext(PaneWidthContext) !== null || (room?.size === "stone" && room.faces !== null);
  useWindowRoom(boxed);
  useBoxRoom(boxed);
  useRoomNeed();
  return null;
}
