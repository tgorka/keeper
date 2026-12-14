/**
 * The Notes editor's Graph tab: the open note's node, for a note on a drive
 * (a `keeper-files` drive's notes vault). A note in a git vault has no node,
 * so it has no tab: {@link useNoteGraph} answers `false` and the editor
 * renders none.
 *
 * The note's node (made on demand), its tags and connections, editable, and
 * a small structure view around it.
 */
import { useCallback, useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import { graphNeighbourhood, graphNodeOfNote } from "@/lib/ipc/client";
import type { GraphNeighbourhoodVm } from "@/lib/ipc/gen/GraphNeighbourhoodVm";
import type { GraphNodeAnswerVm } from "@/lib/ipc/gen/GraphNodeAnswerVm";
import { NodePanel } from "./node-panel";
import { StructureView } from "./structure-view";

/** The most nodes the note's small structure view draws. */
export const NOTE_STRUCTURE_LIMIT = 40;

/**
 * Whether the note has a Graph tab: `true` for a note on a drive, `false`
 * otherwise (and where the graph is not part of the build), `null` while
 * asking.
 */
export function useNoteGraph(vaultId: string, noteId: string | null): boolean | null {
  const [has, setHas] = useState<boolean | null>(null);
  useEffect(() => {
    if (noteId === null) {
      setHas(false);
      return;
    }
    let live = true;
    setHas(null);
    // An `async` wrapper so a call that throws at once (a host without the
    // command) lands in the same `catch` as one that rejects: no tab.
    (async () => graphNodeOfNote(vaultId, noteId))()
      .then((answer) => {
        if (live) setHas(answer !== null);
      })
      .catch(() => {
        if (live) setHas(false);
      });
    return () => {
      live = false;
    };
  }, [vaultId, noteId]);
  return has;
}

export interface NoteGraphPanelProps {
  vaultId: string;
  noteId: string;
}

export function NoteGraphPanel({ vaultId, noteId }: NoteGraphPanelProps) {
  const [answer, setAnswer] = useState<GraphNodeAnswerVm | null>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const [structure, setStructure] = useState<GraphNeighbourhoodVm | null>(null);
  const [refreshKey, setRefreshKey] = useState(0);

  const load = useCallback(async (): Promise<GraphNodeAnswerVm> => {
    const next = await graphNodeOfNote(vaultId, noteId);
    if (next === null) {
      throw new Error("This note is not on a drive.");
    }
    setAnswer(next);
    return next;
  }, [vaultId, noteId]);

  const nodeId = answer?.node?.id ?? null;
  const domain = answer?.domain ?? null;
  const shown = focus ?? nodeId;
  // biome-ignore lint/correctness/useExhaustiveDependencies: `refreshKey` asks again after an edit.
  useEffect(() => {
    if (domain === null || shown === null) {
      setStructure(null);
      return;
    }
    let live = true;
    graphNeighbourhood(domain, shown, 1, NOTE_STRUCTURE_LIMIT)
      .then((vm) => {
        if (live) setStructure(vm);
      })
      .catch(logFailure("graph.note.structure"));
    return () => {
      live = false;
    };
  }, [domain, shown, refreshKey]);

  return (
    <div className="flex max-h-[60vh] flex-col gap-2 overflow-y-auto">
      <NodePanel
        load={load}
        loadKey={`${vaultId}/${noteId}`}
        onChanged={() => setRefreshKey((k) => k + 1)}
        onFocusNode={setFocus}
      />
      {structure && structure.nodes.length > 1 ? (
        <div className="px-3 pb-3">
          <StructureView vm={structure} onFocus={setFocus} className="max-w-sm" />
        </div>
      ) : null}
    </div>
  );
}
