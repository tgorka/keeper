/** What this device and this window show now, as a feed asks it. */
import { useMemo, useSyncExternalStore } from "react";
import { isWindowInFront, onWindowInFront } from "@/hooks/use-in-front";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { presentViews, useShellRegistry } from "@/lib/stores/shell-registry";
import { showingStore } from "./published";

/**
 * The keeper views this device has now, by id: declared, not hidden by the home, and their
 * capability is on. A place offers a way into one only while it is among them.
 */
export function useViewsHere(): ReadonlySet<string> {
  const registry = useShellRegistry((s) => s.registry);
  const capabilities = useCapabilitiesStore((s) => s);
  const hidden = useHiddenViews();
  return useMemo(
    () => new Set(presentViews(registry, capabilities, hidden).map(({ id }) => id)),
    [registry, capabilities, hidden],
  );
}

/**
 * Whether place `id` is currently shown on the map (or in the bar line), independent of whether
 * the top-level window holds focus. Use this when display state or open confirmations must stay
 * intact across window blur while polling is paused separately.
 */
export function useOnMap(id: string): boolean {
  return useSyncExternalStore(followOnMap, () => showingStore.getState().ids.includes(id));
}

/** Whether a person can see place `id` now: its flag or its stone, in a focused visible window. */
export function useSeen(id: string): boolean {
  return useSyncExternalStore(followSeen, () => {
    return isWindowInFront() && showingStore.getState().ids.includes(id);
  });
}

function followOnMap(changed: () => void): () => void {
  return showingStore.subscribe(changed);
}

function followSeen(changed: () => void): () => void {
  const leave = showingStore.subscribe(changed);
  const leaveFront = onWindowInFront(changed);
  return () => {
    leave();
    leaveFront();
  };
}
