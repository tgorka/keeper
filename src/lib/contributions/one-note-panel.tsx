/**
 * A note has one editor (all-in-river Epic 3, Story 3.4: E03-REQ-08). While the map's file frame has it open, under
 * the room that Notes stands in, a panel that shows it says so and leads there; once it is closed on the map, the
 * panel has it again. Whoever presses it in Notes is led there at once. Laid around the note panel here, where it is
 * bound, so that neither the panel nor the lists of Notes know of the map.
 */
import { useEffect, useRef, useState } from "react";
import { useStore } from "zustand";
import type { NoteResolution } from "@/components/notes/note-panel";
import { Button } from "@/components/ui/button";
import type { PanelTargetVm } from "@/lib/ipc/client";
import { isNote } from "@/lib/notes/gone";
import { entryOfNote } from "@/lib/open-note";
import { PANEL_RESOLVING_SENTENCE, type PanelKindBinding, PanelReason } from "@/lib/panel-kinds";
import { riverGroundStore } from "@/lib/room/river-state";
import { type EntryRef, type NoteRef, useRoom } from "@/lib/room/room";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { useNotesListStore } from "@/lib/stores/notes-list";

/** What a panel says of a note that is open over the map. */
export const NOTE_ON_THE_MAP_SENTENCE = "This note is open on the River.";
/** The way to it. */
export const SHOW_ON_THE_MAP_LABEL = "Show it";

type OneNote = NoteResolution & { readonly onTheMap: EntryRef | NoteRef | null };

/** Where the map has the note open; `undefined` while that is looked up. */
function useOnTheMap(target: PanelTargetVm | null): EntryRef | NoteRef | null | undefined {
  const [vaultId, noteId] = target?.kind === "note" ? [target.vaultId, target.noteId] : ["", ""];
  const stands = useStore(riverGroundStore, ({ mounted }) => mounted);
  const open = useStore(leafDraftsStore, ({ openLeaf }) => openLeaf);
  // A file of a drive, opened as such: only its entry tells whether it is this note.
  const file = stands && vaultId !== "" && open?.note === undefined ? open?.entryId : undefined;
  const path = useNotesListStore(({ rows }) =>
    file === undefined
      ? undefined
      : rows.find((row) => row.id === noteId && row.vaultId === vaultId)?.path,
  );
  const [entry, setEntry] = useState<{ of: string; id: string | null } | null>(null);
  const asked = `${vaultId} ${noteId} ${path}`;
  const looks = file !== undefined && path !== undefined;
  useEffect(() => {
    if (!looks) return;
    let live = true;
    void entryOfNote({ vaultId, noteId, path }).then((id) => {
      if (live) setEntry({ of: asked, id });
    });
    return () => {
      live = false;
    };
  }, [looks, vaultId, noteId, path, asked]);
  if (!stands || open === null || vaultId === "") return null;
  const note = { vaultId, noteId };
  if (isNote(open.note, note)) return note;
  if (!looks) return null;
  if (entry?.of !== asked) return undefined;
  return entry.id === file ? { domain: open.place.drive.domain, entryId: file } : null;
}

export const oneNote = (kind: PanelKindBinding<NoteResolution>): PanelKindBinding<OneNote> => ({
  ...kind,
  useResolution(target, folded) {
    const resolution = kind.useResolution(target, folded);
    const onTheMap = useOnTheMap(target);
    const { leadToOpen } = useRoom();
    const key = target?.kind === "note" ? `${target.vaultId} ${target.noteId}` : null;
    /** What the panel showed when it was drawn: that was not pressed now. */
    const shown = useRef(key);
    useEffect(() => {
      if (onTheMap === undefined || shown.current === key) return;
      shown.current = key;
      // Not while React runs its effects: the view is unmounted at once, and what is typed in it kept.
      if (onTheMap !== null) queueMicrotask(() => leadToOpen(onTheMap));
    }, [key, onTheMap, leadToOpen]);
    if (resolution === null) return null;
    const reason =
      onTheMap === null
        ? resolution.reason
        : onTheMap === undefined
          ? PANEL_RESOLVING_SENTENCE
          : NOTE_ON_THE_MAP_SENTENCE;
    return { ...resolution, reason, onTheMap: onTheMap ?? null };
  },
  body(props) {
    const onTheMap = props.resolution?.onTheMap ?? null;
    return onTheMap === null ? kind.body(props) : <OnTheMap at={onTheMap} />;
  },
});

function OnTheMap({ at }: { at: EntryRef | NoteRef }) {
  const { leadToOpen } = useRoom();
  return (
    <div>
      <PanelReason reason={NOTE_ON_THE_MAP_SENTENCE} />
      <Button size="sm" variant="outline" className="mx-4" onClick={() => leadToOpen(at)}>
        {SHOW_ON_THE_MAP_LABEL}
      </Button>
    </div>
  );
}
