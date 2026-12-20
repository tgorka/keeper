/**
 * The `note` panel kind (story 124.3; Story 50.1's header-row rule).
 *
 * Notes' contribution to the panel strip, bound through
 * `src/lib/contributions/panels.tsx`: how a note in a panel looks (its editor),
 * what the panel calls it (its own title), why it cannot open (its vault is
 * gone), and whether it draws the panel's header row (whenever the editor is
 * what is there). The strip decides none of this any more; it asks.
 */
import { type ReactNode, useCallback, useEffect, useState } from "react";
import { deriveTitle, NoteEditor } from "@/components/notes/note-editor";
import { type NoteVaultVm, notesBodyRead, type PanelTargetVm } from "@/lib/ipc/client";
import {
  PANEL_NO_VAULT_SENTENCE,
  PANEL_RESOLVING_SENTENCE,
  type PanelKindBinding,
  PanelReason,
} from "@/lib/panel-kinds";
import { useNoteDocument } from "@/lib/stores/notes-editor";
import { useNotesVaultsStore } from "@/lib/stores/notes-vaults";
import { panelsStore } from "@/lib/stores/panels";

/**
 * Why a note panel cannot show its editor — or null, when it can (Story 50.1).
 *
 * Pure, and read once per render by the frame through {@link NOTE_PANEL}, because
 * two decisions turn on it and they must not be able to disagree: what the body
 * draws, and whether the FRAME draws a header row of its own. Since 50.1 a note
 * panel that mounts its editor draws no panel header at all — the editor's own
 * row carries the panel's fold and close — so a note whose vault is gone would
 * have had no header, and therefore no way to close the panel, if the two
 * answers were derived separately and came apart.
 */
export function noteVaultReason(
  vaults: readonly NoteVaultVm[] | null,
  vaultId: string,
): string | null {
  if (vaults === null) {
    return PANEL_RESOLVING_SENTENCE;
  }
  return vaults.some((vault) => vault.id === vaultId) ? null : PANEL_NO_VAULT_SENTENCE;
}

/**
 * The note's own title, for a panel that has to say which note it is holding.
 *
 * Two sources, because a panel outlives the editor inside it. While the note is
 * open the title is the FIRST LINE OF THE BUFFER — the same derivation the
 * editor's own heading uses, so a title being typed and the name of the panel
 * holding it never disagree. Folded, there is no buffer: the editor is
 * unmounted, its mirror is dropped, and a panel restored from disk at launch
 * never had one. So a folded note panel reads the note once through
 * `notes_body_read`, which is the call Rust already provides for exactly this —
 * "the read half of the one read-modify-write a surface can do to a note it has
 * not opened in the editor" — and nothing else changes on that strip until it
 * is unfolded.
 *
 * `null` for every other kind of target, and `null` while the one read is in
 * flight: the caller falls back to naming the KIND, which is what a panel said
 * about every note before this.
 */
function useNoteTitle(
  vaultId: string | null,
  noteId: string | null,
  folded: boolean,
): string | null {
  const live = useNoteDocument(vaultId, noteId, (d) =>
    d.text === "" ? null : deriveTitle(d.text),
  );
  const [read, setRead] = useState<{ readonly key: string; readonly title: string } | null>(null);
  useEffect(() => {
    if (!folded || vaultId === null || noteId === null) {
      return;
    }
    let alive = true;
    notesBodyRead(vaultId, noteId).then(
      (body) => {
        if (alive) {
          setRead({ key: `${vaultId}\u0000${noteId}`, title: deriveTitle(body.text) });
        }
      },
      // A note that cannot be read is a note this strip cannot name, which is
      // the state it was already in. The unfolded panel says why; a 48px strip
      // has nowhere to put a sentence and no reason to shout.
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [folded, vaultId, noteId]);
  if (live !== null) {
    return live;
  }
  if (vaultId === null || noteId === null || read === null) {
    return null;
  }
  return read.key === `${vaultId}\u0000${noteId}` ? read.title : null;
}

/** A note panel's answers: why it cannot open (`null`: it can), and its title once known. */
export interface NoteResolution {
  readonly reason: string | null;
  readonly title: string | null;
}

/** A note target: the vault has to exist before the editor can open anything.
 *  `reason` is {@link noteVaultReason}'s answer, decided before the frame draws
 *  so that the frame knows whether this is going to draw the panel's header. */
function NotePanelBody({
  panelId,
  vaultId,
  noteId,
  reason,
  frame,
}: {
  panelId: string;
  vaultId: string;
  noteId: string;
  reason: string | null;
  frame: ReactNode;
}) {
  const onOpenNote = useCallback(
    (next: string) => {
      panelsStore.getState().focusPanel(panelId);
      panelsStore.getState().setActiveTarget({ kind: "note", vaultId, noteId: next });
    },
    [vaultId, panelId],
  );

  if (reason !== null) {
    return <PanelReason reason={reason} />;
  }
  return (
    <NoteEditor
      panelId={panelId}
      vaultId={vaultId}
      noteId={noteId}
      onOpenNote={onOpenNote}
      frame={frame}
    />
  );
}

function noteOf(target: PanelTargetVm | null) {
  return target?.kind === "note" ? target : null;
}

/** The `note` kind, as `src/lib/contributions/panels.tsx` binds it. */
export const NOTE_PANEL: PanelKindBinding<NoteResolution> = {
  useResolution(target, folded) {
    const vaults = useNotesVaultsStore((s) => s.vaults);
    const note = noteOf(target);
    const title = useNoteTitle(note?.vaultId ?? null, note?.noteId ?? null, folded);
    return note === null ? null : { reason: noteVaultReason(vaults, note.vaultId), title };
  },
  name: (_target, resolution) => resolution?.title ?? null,
  // Story 50.1: a note panel draws NO header of its own when the editor is
  // what is there — the editor's row says which note, where it lives and what
  // can be done to it. A note whose vault is gone shows a sentence, and a
  // sentence cannot carry a fold or a close: that panel keeps its own row.
  ownsRow: (resolution) => resolution !== null && resolution.reason === null,
  heading: false,
  body({ panelId, target, resolution, frame }) {
    const note = noteOf(target);
    return note === null ? null : (
      <NotePanelBody
        panelId={panelId}
        vaultId={note.vaultId}
        noteId={note.noteId}
        reason={resolution === null ? PANEL_RESOLVING_SENTENCE : resolution.reason}
        frame={frame}
      />
    );
  },
};
