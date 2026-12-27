/**
 * Where the Files view goes next when another view asks for it ("Open in Files" on a graph
 * node's file): the drive, the folder to list and the entry to select.
 *
 * Every part is Rust's: the domain and drive name as `ReadOnlyRootVm` names a drive, the
 * folder and entry as `GraphFileVm` carries them. Nothing here composes a path. The drive's
 * browser in Files ({@link useFilesTarget}) takes the target that names it as soon as it goes
 * there ({@link filesTargetStore}'s `take`), then selects the entry, and opens it where that is asked, if that folder lists: a
 * folder that is gone or fails to list never holds the browser. A target no browser took is
 * let go when the person leaves Files, so it never moves a browser on a later visit.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { goToView } from "@/lib/go-to-view";
import { primaryViewStore } from "./primary-view";

/** A place in a drive the Files view is asked to show. */
export interface FilesTarget {
  domain: string;
  /** The drive's name, as `ReadOnlyRootVm.drive`. */
  drive: string;
  /** The drive-relative folder to list (`""`: the drive's top). */
  folder: string;
  /** The entry to select in that folder. */
  entryId: string;
  /** Open it too, where it is a file: it was asked for itself, not for where it lies. */
  open?: boolean;
  /** Tells two asks for the same place apart. */
  seq: number;
}

interface FilesTargetState {
  target: FilesTarget | null;
  show: (target: Omit<FilesTarget, "seq">) => void;
  /** Let go of the target once its browser has gone there (a later one stays). */
  take: (seq: number) => void;
}

let seq = 0;

export const filesTargetStore = createStore<FilesTargetState>()((set, get) => ({
  target: null,
  show: (target) => {
    seq += 1;
    set({ target: { ...target, seq } });
  },
  take: (done) => {
    if (get().target?.seq === done) set({ target: null });
  },
}));

// Leaving Files lets go of a target no drive's browser took (its drive was not on screen).
primaryViewStore.subscribe((state) => {
  if (state.view !== "files" && filesTargetStore.getState().target !== null) {
    filesTargetStore.setState({ target: null });
  }
});

/**
 * Show `target` in the Files view: switch to it and ask the drive's browser to go there. Where
 * Files is hidden that is said, and no target is left waiting; where a standing room vetoes
 * leaving through `holdViewDoor`, no stale target is parked.
 */
export function showEntryInFiles(target: Omit<FilesTarget, "seq">): void {
  goToView("files", () => filesTargetStore.getState().show(target));
}

/** The target naming this drive, while one waits. */
export function useFilesTarget(domain: string, drive: string): FilesTarget | null {
  return useStore(filesTargetStore, (s) =>
    s.target !== null && s.target.domain === domain && s.target.drive === drive ? s.target : null,
  );
}
