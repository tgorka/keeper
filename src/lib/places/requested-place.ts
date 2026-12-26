/**
 * Opening a place on the river from outside the map (epic-threads, story 2.5, C2-REQ-16).
 *
 * Old links (`keeper://view/sessions`), shortcuts (`⌘7`), a start view (`ui.start_view = "sessions"`),
 * or a restored navigation that still names the retired sessions board all lead to the Companion
 * place on the river.
 */
import { useEffect, useRef } from "react";
import { createStore } from "zustand/vanilla";
import type { Pin, PlaceVm } from "@/components/graph-journey/places/contract";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { capabilitiesStore, isReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { hiddenViews, homeStore } from "@/lib/stores/home";
import {
  primaryViewStore,
  RIVER_VIEW,
  registerLegacySessionsRedirect,
} from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";

export const COMPANION_PLACE_ID = "companion";

export interface RequestedPlaceState {
  placeId: string | null;
  seq: number;
}

export const requestedPlaceStore = createStore<RequestedPlaceState>()(() => ({
  placeId: null,
  seq: 0,
}));

/** Request that the river map stand on `placeId` as soon as that place is published. */
export function requestRiverPlace(placeId: string): void {
  requestedPlaceStore.setState((state) => ({ placeId, seq: state.seq + 1 }));
}

let pendingRiver: (() => void) | null = null;

function clearPendingRiver(): void {
  pendingRiver?.();
  pendingRiver = null;
}

function isRiverPresent(): boolean {
  return presentViews(
    shellRegistryStore.getState().registry,
    capabilitiesStore.getState(),
    hiddenViews(),
  ).some((entry) => entry.id === RIVER_VIEW);
}

function landOnRiver(): boolean {
  if (hiddenViews().includes(RIVER_VIEW)) {
    clearPendingRiver();
    return false;
  }
  const caps = capabilitiesStore.getState();
  if (caps.hydrated && isReducedCapabilityPlatform(caps)) {
    clearPendingRiver();
    return false;
  }
  if (!isRiverPresent()) {
    return false;
  }
  clearPendingRiver();
  if (primaryViewStore.getState().view !== RIVER_VIEW) {
    leaveKeepingDrafts(() => primaryViewStore.getState().setView(RIVER_VIEW));
  }
  return true;
}

/**
 * Navigate to the Companion place on the river. Returns `true` if the river view is shown now, or
 * `false` if waiting for the river view to join the registry (or if the river is unavailable/hidden).
 */
export function openCompanionConversations(): boolean {
  requestRiverPlace(COMPANION_PLACE_ID);
  if (landOnRiver()) {
    return true;
  }
  if (hiddenViews().includes(RIVER_VIEW)) {
    return false;
  }
  const caps = capabilitiesStore.getState();
  if (caps.hydrated && isReducedCapabilityPlatform(caps)) {
    return false;
  }
  clearPendingRiver();
  const initialView = primaryViewStore.getState().view;
  const check = () => {
    if (primaryViewStore.getState().view !== initialView) {
      clearPendingRiver();
      return;
    }
    void landOnRiver();
  };
  const offRegistry = shellRegistryStore.subscribe(check);
  const offCaps = capabilitiesStore.subscribe(check);
  const offHome = homeStore.subscribe(check);
  const offView = primaryViewStore.subscribe((state) => {
    if (state.view !== initialView && state.view !== RIVER_VIEW) {
      clearPendingRiver();
    }
  });
  pendingRiver = () => {
    offRegistry();
    offCaps();
    offHome();
    offView();
  };
  return false;
}

registerLegacySessionsRedirect(() => {
  if (!openCompanionConversations()) {
    const caps = capabilitiesStore.getState();
    if (caps.hydrated && isReducedCapabilityPlatform(caps)) {
      primaryViewStore.setState({ view: hiddenViews().includes("inbox") ? "home" : "inbox" });
    }
  }
});

/** Do what a press on the flag of `pin` does by its feature's own word; `false` leads to its stone. */
export function pressFlag(
  pin: Pin | null | undefined,
  placesById: ReadonlyMap<string, PlaceVm>,
): boolean {
  const press = pin?.kind === "place" ? placesById.get(pin.id)?.press : undefined;
  press?.();
  return press !== undefined;
}

/** Follow requested places in the main river window once each requested place is published. */
export function useRequestedPlace(
  placesById: ReadonlyMap<string, PlaceVm>,
  goPlace: (id: string) => unknown,
  detached: boolean,
): void {
  const handledSeq = useRef(0);
  const goPlaceRef = useRef(goPlace);
  goPlaceRef.current = goPlace;

  useEffect(() => {
    if (detached) return;
    const tryOpen = () => {
      const { placeId, seq } = requestedPlaceStore.getState();
      if (placeId === null || seq <= handledSeq.current) return;
      if (!placesById.has(placeId)) return;
      handledSeq.current = seq;
      void goPlaceRef.current(placeId);
    };
    tryOpen();
    return requestedPlaceStore.subscribe(tryOpen);
  }, [detached, placesById]);
}

export function resetRequestedPlaceForTest(): void {
  clearPendingRiver();
  requestedPlaceStore.setState({ placeId: null, seq: 0 });
}
