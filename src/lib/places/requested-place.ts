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
import type { BareFile, NamedFile } from "@/lib/leaf-key";
import { currentRiverState } from "@/lib/room/river-state";
import { capabilitiesStore, isReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { hiddenViews, homeStore } from "@/lib/stores/home";
import { platformStore } from "@/lib/stores/platform";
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

export interface RequestRiverPlaceOptions {
  /** Open the place's own stone even when it also lives on a drive folder (e.g. org `settings/`). */
  own?: boolean;
  /** Runs once `goPlace` actually commits (`went === true` and matching request `seq`). */
  onArrive?: () => void;
  /** Whose transition it is, for an Ask or About-node hand-over; absent for ordinary visits. */
  actionId?: number;
}

export interface LocatedRiverNode {
  readonly server: string;
  readonly domain: string;
  readonly node: string;
  readonly title: string;
}

export interface RequestRiverNodeOptions {
  /**
   * A file is opened over the stone it lies on, and not only picked there. As a function it is asked
   * before the map moves and again before the file opens: `false`, and neither happens any more.
   */
  open?: boolean | (() => boolean);
  /**
   * The file to open there, for which the map has no node. The link asked for is its folder's then, and `""`
   * where that has none either: the file opens over the stone they stand on. As a function it makes the file
   * first, once the open one lets them go: whoever stays has none made. `null`: none was, which was said.
   */
  bare?: BareFile | (() => Promise<NamedFile | null>);
  /** Runs instead of the map's own refusal where it does not know the node, or not on this device. */
  onMissing?: () => void;
  /** Runs once the River actually arrives on the target node (`located !== null` and matching `seq`). */
  onArrive?: (located: LocatedRiverNode) => void;
}

export interface RequestedPlaceState {
  /** `null` once a map answered it, or the person left the river before one could. */
  placeId: string | null;
  seq: number;
  /** Optional action id carried by an Ask / About-node transition; absent for ordinary visits. */
  actionId?: number;
}

export interface RequestedNodeState {
  /** `null` once a map answered it, or the person left the river before one could. */
  link: string | null;
  seq: number;
}

export const requestedPlaceStore = createStore<RequestedPlaceState>()(() => ({
  placeId: null,
  seq: 0,
}));

export const requestedNodeStore = createStore<RequestedNodeState>()(() => ({
  link: null,
  seq: 0,
}));

let pendingPlaceMeta: { seq: number; own: boolean; onArrive?: () => void } | null = null;
let pendingNodeMeta: (RequestRiverNodeOptions & { seq: number }) | null = null;
/** What the walk of the map in this window tells: the ticket every step takes anew. */
export interface MapTurns {
  ticket(): number;
}
let turns: { readonly current: MapTurns } | null = null;

/** How often the person moved on the map in this window, while there is one. */
export const mapTurn = (): number => turns?.current.ticket() ?? 0;

let inFlightPlaceSeq: number | null = null;
let inFlightNodeSeq: number | null = null;

/** Request that the river map stand on `placeId` as soon as that place is published. */
export function requestRiverPlace(placeId: string, options?: RequestRiverPlaceOptions): void {
  forgetNodeRequest();
  inFlightPlaceSeq = null;
  requestedPlaceStore.setState((state) => {
    const seq = state.seq + 1;
    pendingPlaceMeta =
      options?.own === true || options?.onArrive !== undefined
        ? { seq, own: options.own === true, onArrive: options.onArrive }
        : null;
    const actionId = options?.actionId;
    return { placeId, seq, ...(actionId === undefined ? {} : { actionId }) };
  }, true);
}

/** Request that the river map travel to a node link (`keeper://d/<domain>/node/<id>`). */
export function requestRiverNode(link: string, options?: RequestRiverNodeOptions): void {
  forgetRequest();
  inFlightNodeSeq = null;
  requestedNodeStore.setState((state) => {
    const seq = state.seq + 1;
    pendingNodeMeta = options === undefined ? null : { ...options, seq };
    return { link, seq };
  });
}

/** What was asked of the river last, while the map has neither gone there nor said no: one name from first to last. */
export function askedOfRiver(): string | null {
  const place = requestedPlaceStore.getState();
  if (place.placeId !== null || inFlightPlaceSeq === place.seq) return `place ${place.seq}`;
  const node = requestedNodeStore.getState();
  if (node.link !== null || inFlightNodeSeq === node.seq) return `node ${node.seq}`;
  return null;
}

/** Nobody answers it any more: `seq` rises, so whoever asked can tell that from an answer. */
function forgetRequest(): void {
  pendingPlaceMeta = null;
  const activeInFlight = inFlightPlaceSeq !== null;
  inFlightPlaceSeq = null;
  requestedPlaceStore.setState(
    ({ placeId, seq }) =>
      placeId === null && !activeInFlight ? { placeId, seq } : { placeId: null, seq: seq + 1 },
    true,
  );
}

/** The request made with this `open` is not wanted any more. One the map has taken asks `open` itself. */
export function forgetNodeRequestOf(open: () => boolean): void {
  if (pendingNodeMeta?.open === open) forgetNodeRequest();
}

function forgetNodeRequest(): void {
  pendingNodeMeta = null;
  const activeInFlight = inFlightNodeSeq !== null;
  inFlightNodeSeq = null;
  requestedNodeStore.setState(({ link, seq }) =>
    link === null && !activeInFlight ? { link, seq } : { link: null, seq: seq + 1 },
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

/** Whether the River can be landed on right now (healthy desktop River, not hidden/failed/reduced). */
export function canLandOnRiverNow(): boolean {
  if (currentRiverState() !== "there") {
    return false;
  }
  const caps = capabilitiesStore.getState();
  if (caps.hydrated && isReducedCapabilityPlatform(caps)) {
    return false;
  }
  if (platformStore.getState().disclosure !== null) {
    return false;
  }
  return isRiverPresent();
}

function switchToRiver(commit: () => void): void {
  if (primaryViewStore.getState().view === RIVER_VIEW || hasViewDoor()) {
    primaryViewStore.getState().setView(RIVER_VIEW, commit);
  } else {
    leaveKeepingDrafts(() => primaryViewStore.getState().setView(RIVER_VIEW, commit));
  }
}

function landOnRiver(placeId: string, options?: RequestRiverPlaceOptions): boolean {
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
  switchToRiver(() => requestRiverPlace(placeId, options));
  return true;
}

/**
 * Land immediately on `placeId` on the River without parking a deferred hydration listener.
 * Returns `false` when the River is not `"there"` (absent, hidden, failed, or reduced-capability).
 */
export function landOnRiverNow(placeId: string, options?: RequestRiverPlaceOptions): boolean {
  if (!canLandOnRiverNow()) {
    return false;
  }
  clearPendingRiver();
  switchToRiver(() => requestRiverPlace(placeId, options));
  return true;
}

/**
 * Land immediately on a folder/node link on the River without parking a deferred hydration listener.
 * Returns `false` when the River is not `"there"` (absent, hidden, failed, or reduced-capability).
 */
export function landOnRiverNodeNow(link: string, options?: RequestRiverNodeOptions): boolean {
  if (!canLandOnRiverNow()) {
    return false;
  }
  clearPendingRiver();
  switchToRiver(() => requestRiverNode(link, options));
  return true;
}

/** Navigate to the Companion place on the river, as {@link openOnRiver} does. */
export const openCompanionConversations = (): boolean => openOnRiver(COMPANION_PLACE_ID);

/**
 * Navigate to `placeId` on the river. Returns `true` if the river view is shown now, or `false` if
 * waiting for the river view to join the registry (or if the river is unavailable/hidden).
 */
export function openOnRiver(placeId: string, options?: RequestRiverPlaceOptions): boolean {
  if (landOnRiver(placeId, options)) {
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
  requestRiverPlace(placeId, options);
  clearPendingRiver();
  const initialView = primaryViewStore.getState().view;
  const check = () => {
    if (primaryViewStore.getState().view !== initialView) {
      clearPendingRiver();
      return;
    }
    void landOnRiver(placeId, options);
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
  goPlace: (id: string, options?: { own?: boolean; actionId?: number }) => Promise<boolean>,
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
      const meta = pendingPlaceMeta?.seq === seq ? pendingPlaceMeta : null;
      pendingPlaceMeta = null;
      inFlightPlaceSeq = seq;
      requestedPlaceStore.setState({ placeId: null, seq }, true);
      const how = {
        ...(meta?.own ? { own: true } : {}),
        ...(actionId === undefined ? {} : { actionId }),
      };
      const going =
        Object.keys(how).length === 0
          ? goPlaceRef.current(placeId)
          : goPlaceRef.current(placeId, how);
      void going.then(
        (went) => {
          if (inFlightPlaceSeq === seq) inFlightPlaceSeq = null;
          if (went) {
            if (
              requestedPlaceStore.getState().seq === seq &&
              primaryViewStore.getState().view === RIVER_VIEW
            ) {
              meta?.onArrive?.();
            }
          } else if (requestedPlaceStore.getState().seq === seq) {
            requestedPlaceStore.setState({ placeId: null, seq: seq + 1 }, true);
          }
        },
        (error) => {
          if (inFlightPlaceSeq === seq) inFlightPlaceSeq = null;
          logFailure("places.requested")(error);
        },
      );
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

/**
 * Follow requested node links in the main river window once the map has a frame and is not landing
 * on a restored visit. Fires `onArrive` only when `goNodeLink` commits arrival on the node.
 */
export function useRequestedNode(
  goNodeLink: (
    link: string,
    onMissing?: () => void,
    open?: RequestRiverNodeOptions["open"],
    bare?: RequestRiverNodeOptions["bare"],
  ) => Promise<LocatedRiverNode | null>,
  detached: boolean,
  landing: { readonly current: unknown } | null = LANDED,
  walk: { readonly current: MapTurns } | null = null,
): void {
  const goNodeRef = useRef(goNodeLink);
  goNodeRef.current = goNodeLink;

  useEffect(() => {
    if (detached || walk === null) return;
    turns = walk;
    return () => {
      if (turns === walk) turns = null;
    };
  }, [detached, walk]);

  useEffect(() => {
    if (detached || landing === null) return;
    const tryOpen = () => {
      if (landing.current !== null) return;
      const { link, seq } = requestedNodeStore.getState();
      if (link === null) return;
      const meta = pendingNodeMeta?.seq === seq ? pendingNodeMeta : null;
      pendingNodeMeta = null;
      inFlightNodeSeq = seq;
      requestedNodeStore.setState({ link: null, seq });
      const missing = meta?.onMissing;
      // Whoever asked for something else meanwhile is not sent to where this one would have led.
      const onMissing =
        missing &&
        (() => {
          if (requestedNodeStore.getState().seq === seq) missing();
        });
      const going = meta?.bare
        ? goNodeRef.current(link, onMissing, meta.open, meta.bare)
        : meta?.open
          ? goNodeRef.current(link, onMissing, meta.open)
          : onMissing === undefined
            ? goNodeRef.current(link)
            : goNodeRef.current(link, onMissing);
      void going.then(
        (located) => {
          if (inFlightNodeSeq === seq) inFlightNodeSeq = null;
          if (located !== null) {
            if (
              requestedNodeStore.getState().seq === seq &&
              primaryViewStore.getState().view === RIVER_VIEW
            ) {
              meta?.onArrive?.(located);
            }
          } else if (requestedNodeStore.getState().seq === seq) {
            requestedNodeStore.setState({ link: null, seq: seq + 1 });
          }
        },
        (error) => {
          if (inFlightNodeSeq === seq) inFlightNodeSeq = null;
          logFailure("places.requestedNode")(error);
        },
      );
    };
    tryOpen();
    return requestedNodeStore.subscribe(tryOpen);
  });
  useEffect(() => {
    if (detached) return;
    const off = primaryViewStore.subscribe(({ view }, before) => {
      if (view !== before.view && view !== RIVER_VIEW) forgetNodeRequest();
    });
    return () => {
      off();
      if (primaryViewStore.getState().view !== RIVER_VIEW) forgetNodeRequest();
    };
  }, [detached]);
}

export function resetRequestedPlaceForTest(): void {
  clearPendingRiver();
  activeViewActionId = undefined;
  pendingPlaceMeta = null;
  pendingNodeMeta = null;
  inFlightPlaceSeq = null;
  inFlightNodeSeq = null;
  requestedPlaceStore.setState({ placeId: null, seq: 0 }, true);
  requestedNodeStore.setState({ link: null, seq: 0 });
  turns = null;
}
