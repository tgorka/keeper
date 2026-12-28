/**
 * The file that is open on the map (D-115): which one, what it stands over, and the room it has. The map
 * knows no more of it. What draws it, and the door it is left by, come with the press that opens one
 * (`open-file.tsx`).
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { isSameLeaf, keptLeaf } from "@/lib/leaf-key";
import { type KeptOpenLeaf, leafDraftsStore } from "@/lib/stores/leaf-drafts";
import type { FileRoom } from "@/lib/viewers/file-frame";
import type { Rect } from "../layout";
import { asks, type KeptFile } from "../places/visits";
import type { SearchQuestion } from "../search-question";

export interface OpenLeaf extends KeptOpenLeaf {
  /** Its row in the list it was opened from, which has the focus again when it is closed. */
  row: string | null;
  /** What had the focus when it was opened. */
  returnTo: HTMLElement | null;
  /** The question of the answer it was opened from: it stands over that answer and under any other. */
  over: SearchQuestion | null;
  /** It was opened on the stone, and Back leads from it to the list. */
  step: boolean;
  /** What keeper has to tell whoever had it made, once. */
  notices?: readonly string[];
}

/** Where the stone's face is on the map, and the rock around it. */
export interface FileFace {
  face: Rect;
  rock: Rect;
}

export interface FileLeaveOptions {
  /** Log only a fixed allowlisted error code if the leave check fails (never raw paths or stacks). */
  codeOnlyLog?: boolean;
  /** Called with `true` ONLY when an actual leave confirmation dialog opens, and `false` when it closes. */
  onModalFocus?: (open: boolean) => void;
}

/** The way out of the open file, held by what draws it. */
export interface FileDoor {
  /** Goes once the viewer said that the file may be left; `stays` when it did not go. */
  leave(go: () => void, stays?: () => void): void;
  /** Checks whether the file may be left while keeping it open; `stays` when refused or superseded. */
  ask(go: () => void, stays?: () => void, options?: FileLeaveOptions): void;
  /** Closes the file without asking again after an already-approved leave check. */
  closeApproved(go: () => void): void;
  /** Monotonic edit/state version; increments on intervening edits to invalidate prior leave approvals. */
  editVersion(): number;
  /** Whether a pen/pointer stroke or busy viewer operation is currently active. */
  penDown(): boolean;
  /** Whether a leave confirmation prompt is currently awaiting an answer. */
  asking(): boolean;
  /** What Escape does when the viewer had no use for it: out of the full room, else off the file. */
  back(): void;
  /** Whether a key or a paste is the viewer's: it has the focus, or the pointer. */
  owns(event: Event): boolean;
  /** Whether `target` is in the viewer: what is dropped there is not the map's. */
  holds(target: EventTarget | null): boolean;
}

export interface OpenFileState {
  leaf: OpenLeaf | null;
  /** The room it has: the stone where that is asked for and the map has it, else all of the view. */
  room: FileRoom;
  face: FileFace | null;
  /** A nested dialog or modal owned by the open file's viewer is currently open. */
  modal: boolean;
  /** It stands over the map, which is inert under it. Not while it is hidden itself, under an answer. */
  covers: boolean;
  /** Whether it stands before the person, given the answer that stands, if any. */
  shown(answer: SearchQuestion | null): boolean;
  open(leaf: OpenLeaf | null): void;
  /** What became known of the open file, with the name it has: nothing of it is mounted anew. */
  learn(leaf: OpenLeaf | null): void;
  want(room: FileRoom): void;
  setFace(face: FileFace | null): void;
  /** A dialog of the viewer's is open. */
  setModal(open: boolean): void;
  /** It is open and not to be seen: an answer stands in its place, and the map is the person's. */
  setHidden(hidden: boolean): void;
  door: { current: FileDoor | null };
  /** Goes at once while no file is open, else when it may be left; `stays` when it did not go. */
  leave(go: () => void, stays?: () => void): void;
  /** `go`, asked first as `leave` does, but for a way `unless` says leaves nothing. */
  first<To extends unknown[]>(
    go: (...to: To) => void,
    unless?: (...to: To) => boolean,
  ): (...to: To) => void;
  /** Whether a key or a paste is the open file's and not the map's. */
  owns(event: Event): boolean;
}

export function useOpenFile(detached: boolean): OpenFileState {
  const [leaf, setLeaf] = useState<OpenLeaf | null>(() => {
    const kept = detached ? null : leafDraftsStore.getState().restorableOpenLeaf();
    return kept && { ...kept, row: null, returnTo: null, over: null, step: false };
  });
  const [wanted, want] = useState<FileRoom>("stone");
  const [face, setFace] = useState<FileFace | null>(null);
  const [modal, setModal] = useState(false);
  const [hidden, setHidden] = useState(false);
  const door = useRef<FileDoor | null>(null);
  // What was open when the map was taken off the screen, and is not here again, is open nowhere: a room that asks
  // would lead to it.
  const isHere = useRef(leaf !== null);
  useEffect(() => {
    if (!detached && !isHere.current) leafDraftsStore.getState().setOpenLeaf(null);
  }, [detached]);
  const learn = useCallback(
    (next: OpenLeaf | null) => {
      if (!detached) leafDraftsStore.getState().setOpenLeaf(next && keptLeaf(next));
      setLeaf(next);
    },
    [detached],
  );
  const open = useCallback(
    (next: OpenLeaf | null) => {
      want("stone");
      setModal(false);
      setHidden(false);
      learn(next);
    },
    [learn],
  );
  const leave = useCallback((go: () => void, stays?: () => void) => {
    if (door.current === null) go();
    else door.current.leave(go, stays);
  }, []);
  const room = face === null ? "full" : wanted;
  return useMemo(
    () => ({
      leaf,
      room,
      face,
      modal,
      // Under an answer it has no face, and so no other room than the full one.
      covers: leaf !== null && !hidden && (room === "full" || modal),
      shown: (answer) =>
        leaf !== null &&
        (answer === null || (leaf.over !== null && asks(leaf.over) === asks(answer))),
      open,
      learn,
      want,
      setFace,
      setModal,
      setHidden,
      door,
      leave,
      first:
        <To extends unknown[]>(go: (...to: To) => void, unless?: (...to: To) => boolean) =>
        (...to: To) =>
          unless?.(...to) ? go(...to) : leave(() => go(...to)),
      owns: (event) => door.current?.owns(event) ?? false,
    }),
    [leaf, room, face, modal, hidden, open, learn, leave],
  );
}

/** What the walk asks of the open file: only one opened on the stone is a step. */
export function walkFile({ leaf, open, leave }: OpenFileState, shown: boolean) {
  return {
    file: (under: boolean): KeptFile | null => {
      if (leaf === null || !leaf.step || !(under || shown)) return null;
      const { over, row } = leaf;
      return { ...keptLeaf(leaf), over, row };
    },
    openFile: (kept: KeptFile | null) => {
      if (kept === null) {
        if (leaf?.step) open(null);
      } else if (!leaf?.step || !isSameLeaf(kept, leaf)) {
        open({ ...kept, returnTo: null, step: true });
      }
    },
    away: leave,
  };
}
