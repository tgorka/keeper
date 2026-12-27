/**
 * The shell's three states for the River ground (all-in-river AR/AD-5, E01-REQ-11).
 *
 * - `"not-yet"`: the shell registry has not answered yet.
 * - `"not-here"`: the River is absent from this build's registry, hidden by this device's home,
 *   gated off by capabilities, or failed to load/render.
 * - `"there"`: the River is present and healthy; desktop views in `ROOMS` stand in rooms over it.
 *
 * When the state is `"not-yet"` or `"not-here"`, views open directly without `<Ground>` and the
 * side menu is forced visible (overriding any `ui.menu = hidden` preference in Epic 4).
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { type CapabilitiesState, useCapabilitiesStore } from "@/lib/stores/capabilities";
import { useHiddenViews } from "@/lib/stores/home";
import { RIVER_VIEW } from "@/lib/stores/primary-view";
import { presentViews, useShellRegistry } from "@/lib/stores/shell-registry";

export type RiverState = "there" | "not-yet" | "not-here";

export interface RiverStateInput {
  registry: ShellRegistryVm | null;
  capabilities: CapabilitiesState;
  hiddenViews: readonly string[];
  failed: boolean;
}

export interface RiverFailureState {
  /** Whether the River map failed to load or threw on this visit. */
  failed: boolean;
  /** Mirror `Ground`'s map-failure state into the shell. */
  setFailed: (failed: boolean) => void;
}

/** Vanilla store mirroring whether the River map has failed, shared by `Ground` and `AppShell`. */
export const riverFailureStore = createStore<RiverFailureState>()((set) => ({
  failed: false,
  setFailed: (failed) => set((state) => (state.failed === failed ? state : { failed })),
}));

/** Pure derivation of the shell's River state from registry, capabilities, home and failure. */
export function deriveRiverState({
  registry,
  capabilities,
  hiddenViews,
  failed,
}: RiverStateInput): RiverState {
  if (registry === null) {
    return "not-yet";
  }
  if (failed) {
    return "not-here";
  }
  const present = presentViews(registry, capabilities, hiddenViews);
  return present.some((entry) => entry.id === RIVER_VIEW) ? "there" : "not-here";
}

/** Live River state for the desktop shell and side-menu visibility override. */
export function useRiverState(): RiverState {
  const registry = useShellRegistry((s) => s.registry);
  const capabilities = useCapabilitiesStore((s) => s);
  const hiddenViews = useHiddenViews();
  const failed = useStore(riverFailureStore, (s) => s.failed);
  return deriveRiverState({ registry, capabilities, hiddenViews, failed });
}
