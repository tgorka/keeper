/**
 * Opening a place on the river from outside the map (epic-threads, story 2.5, C2-REQ-16).
 *
 * Old links (`keeper://view/sessions`), shortcuts (`⌘7`), a start view (`ui.start_view = "sessions"`),
 * or a restored navigation that still names the retired sessions board all lead to the Companion
 * place on the river.
 */
import { useEffect, useRef } from "react";
import { createStore } from "zustand/vanilla";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { logFailure } from "@/lib/failure";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { capabilitiesStore, isReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { hiddenViews, homeStore } from "@/lib/stores/home";
import {
  hasViewDoor,
  primaryViewStore,
  RIVER_VIEW,
  registerLegacySessionsRedirect,
} from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";

export const COMPANION_PLACE_ID = "companion";
/** T3 Code's client on the map's large stone. */
export const CONVERSATION_PLACE_ID = "conversation";

export interface RequestedPlaceState {
  /** `null` once a map answered it, or the person left the river before one could. */
  placeId: string | null;
  seq: number;
  /** Optional action id carried by an Ask / About-node transition; absent for ordinary visits. */
  actionId?: number;
}

export const requestedPlaceStore = createStore<RequestedPlaceState>()(() => ({
  placeId: null,
  seq: 0,
}));

/** Request that the river map stand on `placeId` as soon as that place is published. */
export function requestRiverPlace(placeId: string, actionId?: number): void {
  requestedPlaceStore.setState(
    (state) => ({
      placeId,
      seq: state.seq + 1,
      ...(actionId === undefined ? {} : { actionId }),
    }),
    true,
  );
}

/** Nobody answers it any more: `seq` rises, so whoever asked can tell that from an answer. */
function forgetRequest(): void {
  requestedPlaceStore.setState(
    ({ placeId, seq }) => (placeId === null ? { placeId, seq } : { placeId: null, seq: seq + 1 }),
    true,
  );
}

let activeViewActionId: number | undefined;

/** Tag a synchronous full-screen Companion view transition with `actionId` so ordinary visits cannot claim it. */
export function withPlaceViewAction<T>(actionId: number | undefined, run: () => T): T {
  const prev = activeViewActionId;
  activeViewActionId = actionId;
  try {
    return run();
  } finally {
    activeViewActionId = prev;
  }
}

/** Action id of the in-progress full-screen Companion view switch, or `undefined` for ordinary visits. */
export function currentPlaceViewActionId(): number | undefined {
  return activeViewActionId;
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

function landOnRiver(placeId: string, actionId?: number): boolean {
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
  const commit = () => requestRiverPlace(placeId, actionId);
  if (primaryViewStore.getState().view === RIVER_VIEW || hasViewDoor()) {
    primaryViewStore.getState().setView(RIVER_VIEW, commit);
  } else {
    leaveKeepingDrafts(() => primaryViewStore.getState().setView(RIVER_VIEW, commit));
  }
  return true;
}

/** Navigate to the Companion place on the river, as {@link openOnRiver} does. */
export const openCompanionConversations = (): boolean => openOnRiver(COMPANION_PLACE_ID);

/**
 * Navigate to `placeId` on the river. Returns `true` if the river view is shown now, or `false` if
 * waiting for the river view to join the registry (or if the river is unavailable/hidden).
 */
export function openOnRiver(placeId: string, actionId?: number): boolean {
  if (landOnRiver(placeId, actionId)) {
    return true;
  }
  if (hiddenViews().includes(RIVER_VIEW)) {
    return false;
  }
  const caps = capabilitiesStore.getState();
  if (caps.hydrated && isReducedCapabilityPlatform(caps)) {
    return false;
  }
  // River is not in the registry yet: park the request for hydration and land once it joins.
  requestRiverPlace(placeId, actionId);
  clearPendingRiver();
  const initialView = primaryViewStore.getState().view;
  const check = () => {
    if (primaryViewStore.getState().view !== initialView) {
      clearPendingRiver();
      return;
    }
    void landOnRiver(placeId, actionId);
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

const LANDED = { current: null };

/**
 * Follow requested places in the main river window once each requested place is published. `landing`: the
 * step the map is on its way with, as one that is mounted anew goes back to where it was left; what is asked
 * for waits for that, or the way back would take its place. `null`: the map has drawn no frame yet.
 * Each is answered once, whichever map does it: one that is mounted later stands where it was left. When
 * `goPlace` says that the person stayed, as in a file they would not leave, the request is nobody's any more.
 */
export function useRequestedPlace(
  placesById: ReadonlyMap<string, PlaceVm>,
  goPlace: (id: string, options?: { actionId?: number }) => Promise<boolean>,
  detached: boolean,
  landing: { readonly current: unknown } | null = LANDED,
): void {
  const goPlaceRef = useRef(goPlace);
  goPlaceRef.current = goPlace;

  // At every drawing: the map says nothing else when it has come.
  useEffect(() => {
    if (detached || landing === null) return;
    const tryOpen = () => {
      if (landing.current !== null) return;
      const { placeId, seq, actionId } = requestedPlaceStore.getState();
      if (placeId === null || !placesById.has(placeId)) return;
      requestedPlaceStore.setState({ placeId: null, seq }, true);
      const invoke =
        actionId === undefined
          ? goPlaceRef.current(placeId)
          : goPlaceRef.current(placeId, { actionId });
      void invoke.then((went) => {
        if (!went && requestedPlaceStore.getState().seq === seq)
          requestedPlaceStore.setState({ placeId: null, seq: seq + 1 }, true);
      }, logFailure("places.requested"));
    };
    tryOpen();
    return requestedPlaceStore.subscribe(tryOpen);
  });
  useEffect(() => {
    if (detached) return;
    const off = primaryViewStore.subscribe(({ view }, before) => {
      // The map stays under a view of keeper's (D-123): what comes only then calls nobody out of it.
      if (view !== before.view && view !== RIVER_VIEW) forgetRequest();
    });
    return () => {
      off();
      if (primaryViewStore.getState().view !== RIVER_VIEW) forgetRequest();
    };
  }, [detached]);
}

export function resetRequestedPlaceForTest(): void {
  clearPendingRiver();
  activeViewActionId = undefined;
  requestedPlaceStore.setState({ placeId: null, seq: 0 }, true);
}
