/**
 * "Attach to note" on Files' selection (Story 45.13; story 124.3's fill
 * `notes.attach-to-note` of `files/selection-actions/v1`).
 *
 * Notes' own control in Files' header: the button, and the dialog it opens.
 * Files hands it the attachable selected paths and nothing else; which vault a
 * note would go into is notes' rule, so it lives here — offered only while a
 * vault is open, and never for a selection of only folders (a note embeds a
 * file, and there is no element for a directory). Nothing at all is drawn
 * without either, so Files' header row is exactly what it was.
 *
 * Deliberately not gated on `write.writable`. That flag answers "may keeper
 * change this file", and attaching changes the NOTE, not the file — a
 * read-only PDF on a paused drive is a perfectly good thing to put in a note.
 */
import { Paperclip } from "lucide-react";
import { useState } from "react";
import { ATTACH_TO_NOTE_LABEL, AttachToNoteDialog } from "@/components/notes/attach-to-note-dialog";
import { Button } from "@/components/ui/button";
import { IconHint } from "@/components/ui/tooltip";
import { useNotesVaultsStore } from "@/lib/stores/notes-vaults";

export interface AttachToNoteActionProps {
  /** The selected files' absolute paths, in the tree's own order. */
  sources: string[];
}

export function AttachToNoteAction({ sources }: AttachToNoteActionProps) {
  // A boolean rather than a captured selection, so `sources` stays live from
  // Files' selection on every render rather than frozen at open time: a
  // background listing refresh can drop a vanished row while the modal is
  // open, and a snapshot would still be offering it. The write-time plan is
  // authoritative regardless.
  const [attaching, setAttaching] = useState(false);
  // Which vault a note would be attached to. Files browses every synced
  // folder, but a note lives in the open vault and nowhere else.
  const activeVaultId = useNotesVaultsStore((s) => s.activeVaultId);
  return (
    <>
      {/* `Paperclip` is the app's attach glyph — the composer's and
        `AttachFileButton`'s — rather than `NotebookPen`, which Files already
        draws on every notes-vault folder in the tree below. */}
      {sources.length > 0 && activeVaultId !== null && (
        <IconHint label={ATTACH_TO_NOTE_LABEL}>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={ATTACH_TO_NOTE_LABEL}
            className="shrink-0"
            onClick={() => setAttaching(true)}
          >
            <Paperclip aria-hidden="true" />
          </Button>
        </IconHint>
      )}
      {/* Mounted only while open: it holds a search and an outcome that belong
        to one gesture. A portal, so where it is mounted does not move it. */}
      {attaching && activeVaultId !== null && (
        <AttachToNoteDialog
          vaultId={activeVaultId}
          sources={sources}
          onClose={() => setAttaching(false)}
        />
      )}
    </>
  );
}
