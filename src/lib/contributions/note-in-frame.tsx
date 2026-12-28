/**
 * A note in the map's file frame (all-in-river Epic 3, Story 3.4: E03-REQ-08): the one note editor, as quick capture
 * mounts it, told what the frame has to know. keeper's shell brings it to the map (`JourneyShell.notes`), so the
 * map's own code holds nothing of it, and the press that opens a note loads it.
 *
 * It keeps what is written by itself: leaving asks nothing, saves as a closed panel of Notes does, and an empty new
 * note goes again by Rust's rule. The name of the note stands in the frame's bar, and its path in the editor's row.
 */
import { useEffect } from "react";
import type { NoteInFrameProps } from "@/components/graph-journey/shell-port";
import { NoteEditor, noteTitle } from "@/components/notes/note-editor";
import { isNote, onNoteGone } from "@/lib/notes/gone";
import { openLinkedNote } from "@/lib/open-note";
import { useNoteDocument } from "@/lib/stores/notes-editor";

const NOTHING_TO_SAY: readonly string[] = [];
/** The bar follows each letter of the first line; the map is drawn anew for it once they pause. */
const TITLE_PAUSE_MS = 600;

export default function NoteInFrame({
  vaultId,
  noteId,
  notices = NOTHING_TO_SAY,
  frame,
  onTitle,
  onGone,
}: NoteInFrameProps) {
  const title = useNoteDocument(vaultId, noteId, ({ node, base, text }) =>
    noteTitle(node, base, text),
  );
  useEffect(() => frame.say({ title: { text: title } }), [frame, title]);
  useEffect(() => {
    const paused = setTimeout(() => onTitle(title), TITLE_PAUSE_MS);
    return () => clearTimeout(paused);
  }, [title, onTitle]);
  useEffect(
    () =>
      onNoteGone((gone) => {
        if (isNote(gone, { vaultId, noteId })) onGone();
      }),
    [vaultId, noteId, onGone],
  );
  return (
    <div className="flex h-full min-h-0 flex-col bg-background text-foreground [&_header_h1]:hidden">
      {notices.map((notice) => (
        <p key={notice} role="status" className="border-b px-3 py-1 text-meta">
          {notice}
        </p>
      ))}
      <div className="min-h-0 flex-1">
        <NoteEditor
          vaultId={vaultId}
          noteId={noteId}
          onOpenNote={(next) => void openLinkedNote({ vaultId, noteId: next })}
        />
      </div>
    </div>
  );
}
