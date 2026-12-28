/**
 * Notes that went for good while keeper runs: nobody wrote in a new one, a person deleted it, or it was not there
 * when it was opened. Whoever keeps a way back to a note, as the map's Back and Forward, forgets it then. The
 * panels hear of it in their own store.
 */
export interface NoteId {
  vaultId: string;
  noteId: string;
}

const heard = new Set<(note: NoteId) => void>();

export function tellNoteGone(vaultId: string, noteId: string): void {
  for (const one of [...heard]) one({ vaultId, noteId });
}

/** Answers what ends it. */
export function onNoteGone(hear: (note: NoteId) => void): () => void {
  heard.add(hear);
  return () => {
    heard.delete(hear);
  };
}

export const isNote = (a: NoteId | undefined, b: NoteId): boolean =>
  a?.vaultId === b.vaultId && a.noteId === b.noteId;
