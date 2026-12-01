/**
 * Files' slot fills (story 124.3, MA/AD-9).
 *
 * The Files pane's binding module, outside `src/components/` like
 * `panels.tsx`: `layout/files-pane.tsx` fills `files/selection-actions/v1`
 * through {@link FILES_SELECTION_ACTIONS} and imports no other feature's
 * control for it. Notes fills it with Attach to note, which decides for
 * itself — an open vault — whether it is offered.
 *
 * `src/test/contribution-bindings.test.ts` fails on a fill the registry names
 * that this table does not bind, and on a binding nothing names.
 */
import type { SlotFills } from "@/components/layout/slot";
import { AttachToNoteAction } from "@/components/notes/attach-to-note-action";

/** Files' header, acting on the current selection. */
export const FILES_SELECTION_ACTIONS_SLOT = "files/selection-actions/v1";

/** What `files/selection-actions/v1` hands each fill. */
export interface FilesSelectionActionProps {
  /** The selected files' absolute paths, folders left out, in the tree's own order. */
  sources: string[];
}

/** Fill component id → the control, for `files/selection-actions/v1`. */
export const FILES_SELECTION_ACTIONS: SlotFills<FilesSelectionActionProps> = {
  "notes.attach-to-note": AttachToNoteAction,
};
