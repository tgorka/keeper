/** {@link allPlaces} as this device and this window have them now, read from what the menu reads. */
import { useMemo } from "react";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { BRIDGE_HEALTH_LABEL } from "@/lib/bridges";
import { useWorstBridgeHealth } from "@/lib/stores/bridge-health";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { useCompanion } from "@/lib/stores/companion";
import { useOpensHere } from "@/lib/stores/companion-inside";
import { usePendingDraftCount } from "@/lib/stores/drafts";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { useDraftedCount } from "@/lib/stores/proposed-drafts";
import { presentViews, useShellRegistry } from "@/lib/stores/shell-registry";
import { allPlaces, type ListedPlace, type Said } from "./all-places";

export function useAllPlaces(places: readonly PlaceVm[]): ListedPlace[] {
  const registry = useShellRegistry((s) => s.registry);
  const capabilities = useCapabilitiesStore((s) => s);
  const hidden = useHiddenViews();
  const opensHere = useOpensHere();
  const on = useCompanion((s) => s.on);
  const pending = usePendingDraftCount() + useDraftedCount();
  const health = useWorstBridgeHealth();
  return useMemo(() => {
    const marks: Record<string, Said | null> = {
      approval: pending > 0 ? { tone: "warn", text: `${pending} pending` } : null,
      bridges:
        health === null
          ? null
          : { tone: health === "healthy" ? "quiet" : "warn", text: BRIDGE_HEALTH_LABEL[health] },
    };
    return allPlaces({
      views: presentViews(registry, capabilities, hidden),
      companion: opensHere && on === true,
      places,
      marks,
    });
  }, [registry, capabilities, hidden, opensHere, on, pending, health, places]);
}
