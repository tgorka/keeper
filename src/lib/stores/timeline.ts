/**
 * Timeline mirror store (AD-9, AD-20).
 *
 * A vanilla zustand store created *outside* React. It holds only the ordered
 * {@link TimelineItemVm} array streamed from Rust for one open room — a pure
 * mirror of the SDK `Timeline`'s snapshot-then-diff sequence, never a source of
 * truth. `applyBatch` folds each {@link TimelineOp} onto an immutable array by
 * index via the shared {@link applyDiffOp} reducer and **never sorts, re-sorts,
 * or re-orders**. A `Reset` replaces contents wholesale, which is why
 * re-subscribing (StrictMode remount, room re-open) never duplicates items.
 *
 * The chat's open room is {@link timelineStore}; a second open timeline (the
 * notes view's dock) makes its own with {@link createTimelineStore}, so it
 * never disturbs the chat's.
 */
import { createStore, type StoreApi } from "zustand/vanilla";
import type { TimelineBatch, TimelineItemVm, TimelineOp } from "@/lib/ipc/client";
import { applyDiffOp } from "@/lib/stores/vector-diff";

/**
 * Fold a single op onto `items`, returning a new array (immutable). Delegates to
 * the shared, range-guarded {@link applyDiffOp} reducer — pure, and never sorts.
 * `TimelineOp` (its single-item ops carry `item`, list ops carry `items`) is
 * assignable to the reducer's canonical `DiffOp` union.
 */
function applyOp(items: TimelineItemVm[], op: TimelineOp): TimelineItemVm[] {
  return applyDiffOp(items, op);
}

/** A thread open beside a room (D-52; Companion E05 S3). */
export interface OpenThread {
  /** The room's view it was opened from. */
  view: number;
  /** What it was opened by: the key of one of its messages in that view, or its name. */
  key: string;
  /** What keeper calls the thread, or `null` while the page was not told. */
  name: string | null;
}

export interface TimelineState {
  /** The ordered timeline, exactly as Rust streamed it. */
  items: TimelineItemVm[];
  /**
   * The view these items are drawn in: its timeline subscription's id, which every
   * act on them names (D-52), or `null` while none is open.
   */
  view: number | null;
  /** What keeper calls the thread this view shows; `null` for a room's, and until it is open. */
  thread: string | null;
  /** The thread open beside this room, or `null`. */
  beside: OpenThread | null;
  /** The view was opened: its subscription answered `view`, and `thread` for a thread's. */
  opened: (view: number, thread?: string) => void;
  /** Open `thread` beside the room, or close the one that is. */
  openBeside: (thread: OpenThread | null) => void;
  /** The thread opened by `key` is the one keeper calls `name`. */
  nameBeside: (key: string, name: string) => void;
  /** Apply one streamed batch (its ops in sequence). */
  applyBatch: (batch: TimelineBatch) => void;
  /** Reset to the empty state (on room change / unsubscribe). */
  clear: () => void;
}

/** A timeline mirror for one open room. */
export function createTimelineStore(): StoreApi<TimelineState> {
  return createStore<TimelineState>()((set) => ({
    items: [],
    view: null,
    thread: null,
    beside: null,
    opened: (view, thread) => set({ view, thread: thread ?? null }),
    openBeside: (beside) => set({ beside }),
    nameBeside: (key, name) =>
      set(({ beside }) =>
        beside === null || beside.key !== key || beside.name === name
          ? {}
          : { beside: { ...beside, name } },
      ),
    applyBatch: (batch) =>
      set((state) => ({
        items: batch.ops.reduce(applyOp, state.items),
      })),
    clear: () => set({ items: [], view: null, thread: null, beside: null }),
  }));
}

/** The chat's open room. The source of truth for timeline state stays in Rust. */
export const timelineStore = createTimelineStore();
