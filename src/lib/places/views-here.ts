/**
 * The keeper views this device has now, by id: declared, not hidden by the home, and their
 * capability is on. A place offers a way into one only while it is among them.
 */
import { useMemo } from "react";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { presentViews, useShellRegistry } from "@/lib/stores/shell-registry";

export function useViewsHere(): ReadonlySet<string> {
  const registry = useShellRegistry((s) => s.registry);
  const capabilities = useCapabilitiesStore((s) => s);
  const hidden = useHiddenViews();
  return useMemo(
    () => new Set(presentViews(registry, capabilities, hidden).map(({ id }) => id)),
    [registry, capabilities, hidden],
  );
}
