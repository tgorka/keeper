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
import { logFailure } from "@/lib/failure";
import type { PanelTargetVm } from "@/lib/ipc/client";
import { leafKey, leafNames } from "@/lib/leaf-key";
import { isNote, type NoteId } from "@/lib/notes/gone";
import { isNoteOpen, leadToOpenNote } from "@/lib/open-note";
import { PANEL_RESOLVING_SENTENCE, type PanelKindBinding, PanelReason } from "@/lib/panel-kinds";
import { riverGroundStore } from "@/lib/room/river-state";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";

/** What a panel says of a note that is open over the map. */
export const NOTE_ON_THE_MAP_SENTENCE = "This note is open on the River.";
/** The way to it. */
export const SHOW_ON_THE_MAP_LABEL = "Show it";

type OneNote = NoteResolution & { readonly onTheMap: boolean };

const logLead = logFailure("notes.leadToTheMap");
/** Also where an answer lies over it. */
const leadThere = (note: NoteId) => void leadToOpenNote(note).catch(logLead);

/** Whether the map has the note open; `undefined` while that is looked up. */
function useIsOnTheMap(target: PanelTargetVm | null): boolean | undefined {
  const [vaultId, noteId] = target?.kind === "note" ? [target.vaultId, target.noteId] : ["", ""];
  const stands = useStore(riverGroundStore, ({ mounted }) => mounted);
  const open = useStore(leafDraftsStore, ({ openLeaf }) => openLeaf);
  const isAsked = stands && open !== null && vaultId !== "" && open.note === undefined;
  // A file of a drive, opened as such: whether it is this note is looked up once, and again as more is known of it.
  const asked = isAsked ? `${vaultId} ${noteId} ${leafKey(open)}` : null;
  const names = isAsked ? leafNames(open).join("\n") : null;
  const [answer, setAnswer] = useState<{ of: string; isIt: boolean } | null>(null);
  useEffect(() => {
    if (asked === null || names === null) return;
    let live = true;
    void isNoteOpen({ vaultId, noteId }).then((isIt) => {
      if (live) setAnswer({ of: asked, isIt });
    }, logLead);
    return () => {
      live = false;
    };
  }, [vaultId, noteId, asked, names]);
  if (asked !== null) return answer?.of === asked ? answer.isIt : undefined;
  return stands && open !== null && isNote(open.note, { vaultId, noteId });
}

export const oneNote = (kind: PanelKindBinding<NoteResolution>): PanelKindBinding<OneNote> => ({
  ...kind,
  useResolution(target, folded) {
    const resolution = kind.useResolution(target, folded);
    const onTheMap = useIsOnTheMap(target);
    const [vaultId, noteId] = target?.kind === "note" ? [target.vaultId, target.noteId] : ["", ""];
    const key = `${vaultId} ${noteId}`;
    /** What the panel showed when it was drawn: that was not pressed now. */
    const shown = useRef(key);
    useEffect(() => {
      if (onTheMap === undefined || shown.current === key) return;
      shown.current = key;
      // Not while React runs its effects: the view is unmounted at once, and what is typed in it kept.
      if (onTheMap) queueMicrotask(() => leadThere({ vaultId, noteId }));
    }, [key, vaultId, noteId, onTheMap]);
    if (resolution === null) return null;
    const reason =
      onTheMap === undefined
        ? PANEL_RESOLVING_SENTENCE
        : onTheMap
          ? NOTE_ON_THE_MAP_SENTENCE
          : resolution.reason;
    return { ...resolution, reason, onTheMap: onTheMap === true };
  },
  body(props) {
    const { target, resolution } = props;
    return resolution?.onTheMap && target.kind === "note" ? (
      <OnTheMap note={target} />
    ) : (
      kind.body(props)
    );
  },
});

function OnTheMap({ note }: { note: NoteId }) {
  return (
    <div>
      <PanelReason reason={NOTE_ON_THE_MAP_SENTENCE} />
      <Button size="sm" variant="outline" className="mx-4" onClick={() => leadThere(note)}>
        {SHOW_ON_THE_MAP_LABEL}
      </Button>
    </div>
  );
}
