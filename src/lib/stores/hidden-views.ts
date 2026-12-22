/**
 * This device's home, mirrored, and the views it hides (makidrive home, AD-7).
 *
 * Rust resolves the layers — the organisation, the groups, the person, this
 * device — and streams the answer as {@link HomeVm}; this store holds the last
 * one. `home.ts` is this and the leaving of a hidden view; this half reads no
 * shell registry, so the code quick capture shares may ask it (A-15). A window
 * that subscribes to no home hides nothing but Home.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { HomeVm } from "@/lib/ipc/client";

export interface HomeState {
  /** The home as Rust last sent it; `null` until it has answered. */
  home: HomeVm | null;
  /**
   * Whether what is hidden can be acted on: the first home is here, or keeper
   * has stopped waiting for it (`use-home.ts`).
   */
  settled: boolean;
  /** Mirror the streamed home. */
  applyHome: (vm: HomeVm) => void;
  /** Stop waiting for the first home. */
  settle: () => void;
  /** Forget everything: the subscription is gone. */
  reset: () => void;
}

/** The vanilla store, created once at module load like the other mirrors. */
export const homeStore = createStore<HomeState>()((set) => ({
  home: null,
  settled: false,
  applyHome: (vm) => set({ home: vm, settled: true }),
  settle: () => set({ settled: true }),
  reset: () => set({ home: null, settled: false }),
}));

/** React selector hook over {@link homeStore}. */
export function useHomeStore<T>(selector: (state: HomeState) => T): T {
  return useStore(homeStore, selector);
}

/** Before an answer. One array, so a selector answers the same reference. */
const HOME_HIDDEN: readonly string[] = ["home"];

function hiddenOf(state: HomeState): readonly string[] {
  return state.home?.hiddenViews ?? HOME_HIDDEN;
}

/** The view ids the shell must not draw now. */
export function hiddenViews(): readonly string[] {
  return hiddenOf(homeStore.getState());
}

/** Subscribe to the view ids the shell must not draw. */
export function useHiddenViews(): readonly string[] {
  return useHomeStore(hiddenOf);
}

/** Resolves once the home is settled: at once when it already is. */
export function homeSettled(): Promise<void> {
  return new Promise((resolve) => {
    if (homeStore.getState().settled) {
      resolve();
      return;
    }
    const stop = homeStore.subscribe((state) => {
      if (state.settled) {
        stop();
        resolve();
      }
    });
  });
}
