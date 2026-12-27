/**
 * Whose HQ domains this device currently holds, mirrored directly from Rust's
 * `hq_status_subscribe` (`HqStatusVm.holder`). `undefined` until Rust pushes its
 * first snapshot; `{ kind: "nobody" }` when unpaired or forgotten; `{ kind: "failed" }`
 * when Rust startup failed before the holder could be read.
 */
import { createStore } from "zustand/vanilla";
import type { HqHolderVm } from "@/lib/ipc/gen/HqHolderVm";

export type MirrorState = "pending" | "ready" | "failed";

export interface HqHolderState {
  holder: HqHolderVm | undefined;
  /** Whether the HQ holder mirror is waiting, authoritative, or failed. */
  status: MirrorState;
  /** Bumped by `retry()` so mirror hooks tear down and re-open failed subscriptions. */
  retryNonce: number;
  setHolder: (holder: HqHolderVm | undefined) => void;
  markFailed: () => void;
  retry: () => void;
}

function statusOf(holder: HqHolderVm | undefined): MirrorState {
  if (holder === undefined) return "pending";
  return holder.kind === "failed" ? "failed" : "ready";
}

export const hqHolderStore = createStore<HqHolderState>()((set) => ({
  holder: undefined,
  status: "pending",
  retryNonce: 0,
  setHolder: (holder) => set({ holder, status: statusOf(holder) }),
  markFailed: () =>
    set((state) =>
      state.holder === undefined || state.holder.kind === "failed" ? { status: "failed" } : state,
    ),
  retry: () =>
    set((state) =>
      state.holder === undefined || state.holder.kind === "failed" || state.status === "failed"
        ? {
            holder: state.holder?.kind === "failed" ? undefined : state.holder,
            status: "pending",
            retryNonce: state.retryNonce + 1,
          }
        : state,
    ),
}));
