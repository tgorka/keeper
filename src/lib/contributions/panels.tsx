/**
 * Panel kind component id → the kind, and the file panel's slot fills
 * (story 124.3, MA/AD-9).
 *
 * The panel strip's binding module, outside `src/components/` like
 * `views.tsx`: `layout/panel-strip.tsx` draws every bound kind through
 * {@link PANEL_KINDS} and fills `panels/file-actions/v1` through
 * {@link PANEL_FILE_ACTIONS}, and imports no feature's panel or control
 * itself. `file` is the strip's own kind — the viewer registry
 * (`src/lib/viewers/components.tsx`) is what plugs formats into it — and a
 * kind whose component is `null` (`recording`) says it cannot be shown yet.
 *
 * `src/test/contribution-bindings.test.ts` fails on a kind or fill the
 * registry names that these tables do not bind, and on a binding nothing
 * names.
 */
import { A2UI_PANEL } from "@/components/a2ui/a2ui-panel";
import { ExportFileButton } from "@/components/export/export-file-button";
import type { SlotFills } from "@/components/layout/slot";
import { NOTE_PANEL } from "@/components/notes/note-panel";
import type { PanelKindBinding } from "@/lib/panel-kinds";
import { oneNote } from "./one-note-panel";

/** The kind the strip draws itself, through the viewer registry. */
export const HOST_PANEL_KIND = "file";

/**
 * Panel kind component id → the kind. Its key order is the order in which the
 * frame calls every kind's resolution hook for every panel: fixed, so a
 * retarget across kinds keeps the rules of hooks.
 */
export const PANEL_KINDS: Readonly<Record<string, PanelKindBinding<unknown>>> = Object.freeze({
  note: oneNote(NOTE_PANEL),
  // The a2ui module's kind (A2UI/AD-13): keeper's frame around the lazy renderer.
  a2ui: A2UI_PANEL,
});

/** The file panel's controls, before fold and close. */
export const PANEL_FILE_ACTIONS_SLOT = "panels/file-actions/v1";

/** What `panels/file-actions/v1` hands each fill: the file the panel holds. */
export interface PanelFileActionProps {
  profileId: string;
  relativePath: string;
}

/** Fill component id → the control, for `panels/file-actions/v1`. */
export const PANEL_FILE_ACTIONS: SlotFills<PanelFileActionProps> = {
  "export.file": ExportFileButton,
};
