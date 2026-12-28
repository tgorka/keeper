/**
 * What a person searched for and filtered among their recordings, for the Recordings view and for `Find`
 * on the Recordings stone alike (all-in-river Epic 3, Story 3.3, E03-REQ-06): who leaves and comes back
 * finds it as it was. In memory alone and written nowhere, for it is their content (INV-1): it is gone
 * once keeper is closed.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { RecordingFoldersVm } from "@/lib/ipc/gen/RecordingFoldersVm";
import type { RecordingsOf } from "@/lib/ipc/gen/RecordingsOf";

export interface RecordingsFilter {
  query: string;
  tags: readonly string[];
  participant: string;
  /** Calendar days, as the fields give them. */
  startDate: string | null;
  endDate: string | null;
  durability: string | null;
  /** The kind that is listed, and the folders the drives named for it: one is never without the other. */
  kind: RecordingsOf | undefined;
  folders: RecordingFoldersVm | undefined;
  /** What could not be read of the kinds, said beside the count. */
  kindNote: string | null;
}

const NOTHING: RecordingsFilter = {
  query: "",
  tags: [],
  participant: "",
  startDate: null,
  endDate: null,
  durability: null,
  kind: undefined,
  folders: undefined,
  kindNote: null,
};

export const recordingsFilterStore = createStore<RecordingsFilter>(() => NOTHING);

export const filterRecordings = (part: Partial<RecordingsFilter>): void =>
  recordingsFilterStore.setState(part);

/**
 * The kind that was asked for last, while the drives have not answered. One for every list that shows this
 * filter: an answer to one of them is written for all, and may come after the list that asked is gone.
 */
let asked: { readonly only: RecordingsOf | undefined } | null = null;

/** The kind a person wants: the one on its way, else the one that is listed. */
export const wantedKind = (): RecordingsOf | undefined =>
  asked === null ? recordingsFilterStore.getState().kind : asked.only;

/**
 * Ask for `only`, in place of whatever was asked for before. The answer is told by what this returns, which does
 * nothing once another kind was asked for or the filters were cleared. All of them wait for no answer.
 */
export function askForKind(
  only: RecordingsOf | undefined,
): (answer: Partial<Pick<RecordingsFilter, "kind" | "folders" | "kindNote">>) => void {
  const mine = { only };
  asked = mine;
  if (only === undefined) filterRecordings({ kind: undefined, folders: undefined, kindNote: null });
  return (answer) => {
    if (asked !== mine) return;
    asked = null;
    filterRecordings(answer);
  };
}

/** Every recording again, also instead of a kind that is still on its way. */
export function forgetRecordingsFilter(): void {
  asked = null;
  recordingsFilterStore.setState(NOTHING, true);
}

export const useRecordingsFilter = (): RecordingsFilter => useStore(recordingsFilterStore);
