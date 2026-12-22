/** What this device and this window show now, as a feed asks it. */
import { useMemo, useSyncExternalStore } from "react";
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

/** Whether a person can see place `id` now: its flag or its stone, in a window that is not hidden. */
export function useSeen(id: string): boolean {
  return useSyncExternalStore(followSeen, () => {
    return document.visibilityState !== "hidden" && showingStore.getState().ids.includes(id);
  });
}

function followSeen(changed: () => void): () => void {
  const leave = showingStore.subscribe(changed);
  document.addEventListener("visibilitychange", changed);
  return () => {
    leave();
    document.removeEventListener("visibilitychange", changed);
  };
}
