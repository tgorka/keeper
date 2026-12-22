/**
 * This device's home, mirrored (makidrive home, AD-7).
 *
 * Rust resolves the layers — the organisation, the groups, the person, this
 * device — and streams the answer as {@link HomeVm}; this store holds the last
 * one. The Home view draws it, and `hiddenViews` is what every reader of
 * `presentViews` leaves out. Hiding a view changes no permission (INV-2).
 *
 * Home itself is there only for a device in an organisation: until an answer
 * says so, and when the stream fails, it alone is hidden and keeper looks as it
 * did before there was a Home (INV-3).
 *
 * Whoever set the view — a shortcut, a notification, a "back to Inbox" — a
 * hidden one is left here, in one place, before anything draws it.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { HomeVm } from "@/lib/ipc/client";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { type PrimaryView, primaryViewStore } from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";

export interface HomeState {
  /** The home as Rust last sent it; `null` until it has answered. */
  home: HomeVm | null;
  /** Mirror the streamed home. */
  applyHome: (vm: HomeVm) => void;
  /** Forget everything: the subscription is gone. */
  reset: () => void;
}

/** The vanilla store, created once at module load like the other mirrors. */
export const homeStore = createStore<HomeState>()((set) => ({
  home: null,
  applyHome: (vm) => set({ home: vm }),
  reset: () => set({ home: null }),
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

/**
 * Leave a view that is not present for the first one that is, when it or the
 * Inbox is hidden. With neither hidden this does nothing: a view a capability
 * leaves out draws the chat windows, as it always has.
 */
function leaveHiddenView(): void {
  const hidden = hiddenViews();
  const { view, setView } = primaryViewStore.getState();
  if (!hidden.includes(view) && !hidden.includes("inbox")) {
    return;
  }
  const present = presentViews(
    shellRegistryStore.getState().registry,
    capabilitiesStore.getState(),
    hidden,
  );
  const first = present[0];
  if (first !== undefined && !present.some((entry) => entry.id === view)) {
    setView(first.id as PrimaryView);
  }
}

homeStore.subscribe(leaveHiddenView);
primaryViewStore.subscribe(leaveHiddenView);
shellRegistryStore.subscribe(leaveHiddenView);
capabilitiesStore.subscribe(leaveHiddenView);
