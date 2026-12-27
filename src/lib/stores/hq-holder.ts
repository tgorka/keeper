/**
 * Whose HQ domains this device currently holds, mirrored directly from Rust's
 * `hq_status_subscribe` (`HqStatusVm.holder`). `undefined` until Rust pushes its
 * first snapshot; `{ kind: "nobody" }` when unpaired or forgotten.
 */
import { createStore } from "zustand/vanilla";
import type { HqHolderVm } from "@/lib/ipc/gen/HqHolderVm";

export interface HqHolderState {
  holder: HqHolderVm | undefined;
  setHolder: (holder: HqHolderVm | undefined) => void;
}

export const hqHolderStore = createStore<HqHolderState>()((set) => ({
  holder: undefined,
  setHolder: (holder) => set({ holder }),
}));
