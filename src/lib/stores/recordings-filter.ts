/**
 * What a person searched for and filtered among their recordings, for the Recordings view and for `Find`
 * on the Recordings stone alike (all-in-river Epic 3, Story 3.3, E03-REQ-06): who leaves and comes back
 * finds it as it was. In memory alone, for it is their content, and it goes with the lock.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { goesWithTheLock } from "@/lib/goes-with-the-lock";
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
};

export const recordingsFilterStore = createStore<RecordingsFilter>(() => NOTHING);

export const filterRecordings = (part: Partial<RecordingsFilter>): void =>
  recordingsFilterStore.setState(part);

/** Every recording again. */
export const forgetRecordingsFilter = (): void => recordingsFilterStore.setState(NOTHING, true);

export const useRecordingsFilter = (): RecordingsFilter => useStore(recordingsFilterStore);

goesWithTheLock(forgetRecordingsFilter);
