import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import {
  holdViewDoor,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";
import {
  COMPANION_PLACE_ID,
  currentPlaceViewActionId,
  type LocatedRiverNode,
  landOnRiverNodeNow,
  landOnRiverNow,
  openCompanionConversations,
  openOnRiver,
  requestedNodeStore,
  requestedPlaceStore,
  requestRiverNode,
  requestRiverPlace,
  resetRequestedPlaceForTest,
  useRequestedNode,
  useRequestedPlace,
  withPlaceViewAction,
} from "./requested-place";

const DESKTOP = { ...DEFAULT_CAPABILITIES, trayIcon: true };

function registryWithoutJourney(): ShellRegistryVm {
  const current = shellRegistryStore.getState().registry;
  if (current === null) throw new Error("expected setup.ts shell registry");
  return { ...current, views: current.views.filter((v) => v.id !== "journey") };
}

beforeEach(() => {
  resetRequestedPlaceForTest();
  capabilitiesStore.getState().applySnapshot(DESKTOP);
  homeStore.setState({ home: null, settled: true });
  primaryViewStore.setState({ view: "inbox" });
});

describe("openCompanionConversations (C2-REQ-16)", () => {
  it("opens the river and requests the Companion place when journey is present", () => {
    expect(openCompanionConversations()).toBe(true);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedPlaceStore.getState().placeId).toBe(COMPANION_PLACE_ID);
  });

  it("holds until journey joins the shell registry, then lands on the river and Companion place", () => {
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.getState().applyRegistry(registryWithoutJourney());
    try {
      expect(openCompanionConversations()).toBe(false);
      expect(primaryViewStore.getState().view).toBe("inbox");
      expect(requestedPlaceStore.getState().placeId).toBe(COMPANION_PLACE_ID);

      shellRegistryStore.getState().applyRegistry(full);
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(requestedPlaceStore.getState().placeId).toBe(COMPANION_PLACE_ID);
    } finally {
      shellRegistryStore.getState().applyRegistry(full);
    }
  });

  it("does not override when the river is hidden by this device's home", () => {
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["journey"] }));
    expect(openCompanionConversations()).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(requestedPlaceStore.getState().placeId).toBeNull();
  });

  it("defers mutating requestedPlaceStore and avoids premature blur until holdViewDoor approves leaving (R4)", () => {
    let approve: (() => void) | null = null;
    let doorHasCommit: boolean | null = null;
    const releaseDoor = holdViewDoor((go, _view, hasCommit) => {
      approve = go;
      doorHasCommit = hasCommit;
    });
    const button = document.createElement("button");
    let blurs = 0;
    button.addEventListener("blur", () => {
      blurs += 1;
    });
    document.body.append(button);
    button.focus();

    try {
      primaryViewStore.setState({ view: "notes" });

      // While a standing room holds the view door (pending / vetoed), requestedPlaceStore stays untouched.
      expect(openCompanionConversations()).toBe(true);
      expect(doorHasCommit).toBe(true);
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(requestedPlaceStore.getState().placeId).toBeNull();
      expect(blurs).toBe(0);
      expect(document.activeElement).toBe(button);

      // Approving the leave commits both RIVER_VIEW and the requested place.
      (approve as (() => void) | null)?.();
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(requestedPlaceStore.getState().placeId).toBe(COMPANION_PLACE_ID);
    } finally {
      button.remove();
      releaseDoor();
    }
  });

  it("redirects restored navigation naming 'sessions' to the river and Companion place", () => {
    primaryViewStore.getState().setView("sessions" as PrimaryView);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedPlaceStore.getState().placeId).toBe(COMPANION_PLACE_ID);
  });
});

describe("useRequestedPlace", () => {
  const companion = { id: COMPANION_PLACE_ID, title: "Companion" } as PlaceVm;

  it("opens the requested place once it is published on the map, once per request", () => {
    const goPlace = vi.fn(async () => true);
    requestRiverPlace(COMPANION_PLACE_ID);
    const { rerender } = renderHook(
      ({ places }: { places: ReadonlyMap<string, PlaceVm> }) =>
        useRequestedPlace(places, goPlace, false),
      { initialProps: { places: new Map<string, PlaceVm>() } },
    );
    expect(goPlace).not.toHaveBeenCalled();

    rerender({ places: new Map([[COMPANION_PLACE_ID, companion]]) });
    expect(goPlace).toHaveBeenCalledTimes(1);
    expect(goPlace).toHaveBeenCalledWith(COMPANION_PLACE_ID);

    // Re-rendering with the same places does not re-open it.
    rerender({ places: new Map([[COMPANION_PLACE_ID, companion]]) });
    expect(goPlace).toHaveBeenCalledTimes(1);

    // A second request opens it again.
    act(() => requestRiverPlace(COMPANION_PLACE_ID));
    expect(goPlace).toHaveBeenCalledTimes(2);
  });

  it("is answered by one map alone, and by none that comes later", () => {
    const places = new Map([[COMPANION_PLACE_ID, { id: COMPANION_PLACE_ID } as PlaceVm]]);
    const [first, second] = [vi.fn(async () => true), vi.fn(async () => true)];
    requestRiverPlace(COMPANION_PLACE_ID);
    const map = renderHook(() => useRequestedPlace(places, first, false));
    expect(first).toHaveBeenCalledOnce();
    map.unmount();
    renderHook(() => useRequestedPlace(places, second, false));
    expect(second).not.toHaveBeenCalled();
  });

  it("waits for a map that has no frame, or is on its way back to where it was", () => {
    const places = new Map([[COMPANION_PLACE_ID, { id: COMPANION_PLACE_ID } as PlaceVm]]);
    const go = vi.fn(async () => true);
    const landing = { current: "a visit" as string | null };
    requestRiverPlace(COMPANION_PLACE_ID);
    const { rerender } = renderHook(
      ({ drawn }) => useRequestedPlace(places, go, false, drawn ? landing : null),
      { initialProps: { drawn: false } },
    );
    rerender({ drawn: true });
    expect(go).not.toHaveBeenCalled();
    landing.current = null;
    rerender({ drawn: true });
    expect(go).toHaveBeenCalledOnce();
  });

  it("is forgotten when the person leaves the river before its place came", () => {
    const go = vi.fn(async () => true);
    primaryViewStore.setState({ view: RIVER_VIEW });
    requestRiverPlace("conversation");
    const { seq } = requestedPlaceStore.getState();
    const map = renderHook(() => useRequestedPlace(new Map(), go, false));
    primaryViewStore.setState({ view: "files" as PrimaryView });
    map.unmount();
    expect(requestedPlaceStore.getState()).toEqual({ placeId: null, seq: seq + 1 });
  });

  it.each([
    [true, 0],
    [false, 1],
  ])("is nobody's any more when the person stayed where they were (went: %s)", async (went, more) => {
    requestRiverPlace(COMPANION_PLACE_ID);
    const { seq } = requestedPlaceStore.getState();
    const places = new Map([[COMPANION_PLACE_ID, companion]]);
    renderHook(() => useRequestedPlace(places, async () => went, false));
    await act(async () => {});
    expect(requestedPlaceStore.getState()).toEqual({ placeId: null, seq: seq + more });
  });

  it("leaves a request that came after the refused one", async () => {
    let answer = (_: boolean) => {};
    const go = vi.fn(async () => await new Promise<boolean>((done) => (answer = done)));
    requestRiverPlace(COMPANION_PLACE_ID);
    const places = new Map([[COMPANION_PLACE_ID, companion]]);
    renderHook(() => useRequestedPlace(places, go, false));
    act(() => requestRiverPlace("conversation"));
    const asked = requestedPlaceStore.getState();
    await act(async () => answer(false));
    expect(requestedPlaceStore.getState()).toEqual(asked);
  });

  it("is forgotten when a view of keeper's comes over the map, which stays under it", () => {
    const go = vi.fn(async () => true);
    primaryViewStore.setState({ view: RIVER_VIEW });
    const { rerender } = renderHook(
      ({ places }: { places: ReadonlyMap<string, PlaceVm> }) =>
        useRequestedPlace(places, go, false),
      { initialProps: { places: new Map<string, PlaceVm>() } },
    );
    act(() => requestRiverPlace("conversation"));
    act(() => primaryViewStore.setState({ view: "sync" }));
    const here = { ...companion, id: "conversation" };
    rerender({ places: new Map([["conversation", here]]) });
    act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
    rerender({ places: new Map([["conversation", here]]) });
    expect(go).not.toHaveBeenCalled();
  });
  it("does nothing in a detached river window", () => {
    const goPlace = vi.fn(async () => true);
    requestRiverPlace(COMPANION_PLACE_ID);
    renderHook(() => useRequestedPlace(new Map([[COMPANION_PLACE_ID, companion]]), goPlace, true));
    expect(goPlace).not.toHaveBeenCalled();
  });

  it("forwards { own: true } and runs onArrive only when goPlace commits without being superseded", async () => {
    const settings = { id: "settings", title: "Settings" } as PlaceVm;
    const places = new Map<string, PlaceVm>([
      ["settings", settings],
      [COMPANION_PLACE_ID, companion],
    ]);

    // 1. Committed arrival runs onArrive and passes { own: true }.
    primaryViewStore.setState({ view: RIVER_VIEW });
    const onArrive = vi.fn();
    const goPlace = vi.fn(async () => true);
    requestRiverPlace("settings", { own: true, onArrive });
    const hook = renderHook(() => useRequestedPlace(places, goPlace, false));
    expect(goPlace).toHaveBeenCalledWith("settings", { own: true });
    await act(async () => {});
    expect(onArrive).toHaveBeenCalledTimes(1);

    // 2. Refused goPlace (went === false) does NOT run onArrive.
    const refusedArrive = vi.fn();
    goPlace.mockResolvedValueOnce(false);
    act(() => requestRiverPlace("settings", { own: true, onArrive: refusedArrive }));
    await act(async () => {});
    expect(refusedArrive).not.toHaveBeenCalled();

    // 3. Superseded request does NOT run the old onArrive even when the old promise resolves true.
    let resolveFirst = (_: boolean) => {};
    goPlace.mockImplementationOnce(
      () => new Promise<boolean>((resolve) => (resolveFirst = resolve)),
    );
    const firstArrive = vi.fn();
    const secondArrive = vi.fn();
    act(() => requestRiverPlace("settings", { own: true, onArrive: firstArrive }));
    act(() => requestRiverPlace(COMPANION_PLACE_ID, { onArrive: secondArrive }));
    await act(async () => resolveFirst(true));
    expect(firstArrive).not.toHaveBeenCalled();
    expect(secondArrive).toHaveBeenCalledTimes(1);
    hook.unmount();
  });

  it("landOnRiverNow returns false without parking a pending listener when journey is absent", () => {
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.getState().applyRegistry(registryWithoutJourney());
    try {
      expect(landOnRiverNow("settings", { own: true })).toBe(false);
      expect(requestedPlaceStore.getState().placeId).toBeNull();
      shellRegistryStore.getState().applyRegistry(full);
      expect(primaryViewStore.getState().view).toBe("inbox");
      expect(requestedPlaceStore.getState().placeId).toBeNull();
    } finally {
      shellRegistryStore.getState().applyRegistry(full);
    }
  });
});

describe("useRequestedNode", () => {
  it("opens a requested node link and fires onArrive only on committed arrival", async () => {
    const onArrive = vi.fn();
    const located = {
      server: "https://hq.example",
      domain: "alpha",
      node: "m-study",
      title: "study",
    };
    const goNode = vi.fn<() => Promise<LocatedRiverNode | null>>(async () => located);
    const { unmount } = renderHook(() => useRequestedNode(goNode, false));

    expect(landOnRiverNodeNow("keeper://d/alpha/node/m-study", { onArrive })).toBe(true);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(goNode).toHaveBeenCalledWith("keeper://d/alpha/node/m-study");
    await act(async () => {});
    expect(onArrive).toHaveBeenCalledWith(located);

    // Refused arrival (null) does not call onArrive.
    const refused = vi.fn();
    goNode.mockResolvedValueOnce(null);
    act(() => requestRiverNode("keeper://d/alpha/node/other", { onArrive: refused }));
    await act(async () => {});
    expect(refused).not.toHaveBeenCalled();
    expect(requestedNodeStore.getState().link).toBeNull();
    unmount();
  });

  it("cancels in-flight place and node onArrive callbacks when leaving the River before resolution, and cross-cancels superseding requests", async () => {
    const places = new Map<string, PlaceVm>([
      ["settings", { id: "settings", title: "Settings" } as PlaceVm],
    ]);
    let resolvePlace = (_: boolean) => {};
    const goPlace = vi.fn(() => new Promise<boolean>((resolve) => (resolvePlace = resolve)));
    let resolveNode = (_: LocatedRiverNode | null) => {};
    const goNode = vi.fn(
      () => new Promise<LocatedRiverNode | null>((resolve) => (resolveNode = resolve)),
    );

    const placeHook = renderHook(() => useRequestedPlace(places, goPlace, false));
    const nodeHook = renderHook(() => useRequestedNode(goNode, false));

    // 1. Leave River while goPlace is pending: seq bumps once and onArrive never fires even if returning to River.
    primaryViewStore.setState({ view: RIVER_VIEW });
    const placeArrive = vi.fn();
    act(() => requestRiverPlace("settings", { own: true, onArrive: placeArrive }));
    const seqAfterStart = requestedPlaceStore.getState().seq;
    act(() => primaryViewStore.setState({ view: "files" as PrimaryView }));
    expect(requestedPlaceStore.getState().seq).toBe(seqAfterStart + 1);
    act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
    await act(async () => resolvePlace(true));
    expect(placeArrive).not.toHaveBeenCalled();

    // 2. Leave River while goNode is pending: seq bumps once and onArrive never fires.
    const nodeArrive = vi.fn();
    act(() => requestRiverNode("keeper://d/alpha/node/m-study", { onArrive: nodeArrive }));
    const nodeSeqAfterStart = requestedNodeStore.getState().seq;
    act(() => primaryViewStore.setState({ view: "files" as PrimaryView }));
    expect(requestedNodeStore.getState().seq).toBe(nodeSeqAfterStart + 1);
    act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
    await act(async () =>
      resolveNode({
        server: "https://hq.example",
        domain: "alpha",
        node: "m-study",
        title: "study",
      }),
    );
    expect(nodeArrive).not.toHaveBeenCalled();

    // 3. Cross-cancellation: requestRiverNode cancels an in-flight requestRiverPlace, and vice versa.
    const supersededPlace = vi.fn();
    act(() => requestRiverPlace("settings", { own: true, onArrive: supersededPlace }));
    const nextNodeArrive = vi.fn();
    act(() => requestRiverNode("keeper://d/alpha/node/m-study", { onArrive: nextNodeArrive }));
    await act(async () => resolvePlace(true));
    expect(supersededPlace).not.toHaveBeenCalled();

    const supersedingPlace = vi.fn();
    act(() => requestRiverPlace("settings", { own: true, onArrive: supersedingPlace }));
    await act(async () =>
      resolveNode({
        server: "https://hq.example",
        domain: "alpha",
        node: "m-study",
        title: "study",
      }),
    );
    expect(nextNodeArrive).not.toHaveBeenCalled();
    await act(async () => resolvePlace(true));
    expect(supersedingPlace).toHaveBeenCalledTimes(1);

    placeHook.unmount();
    nodeHook.unmount();
  });

  it("carries actionId through openOnRiver/useRequestedPlace and tags synchronous full-screen view switches", () => {
    const goPlace = vi.fn(async () => true);
    const places = new Map([
      ["conversation", { id: "conversation", title: "Conversation" } as PlaceVm],
    ]);
    expect(openOnRiver("conversation", { actionId: 42 })).toBe(true);
    expect(requestedPlaceStore.getState().actionId).toBe(42);
    renderHook(() => useRequestedPlace(places, goPlace, false));
    expect(goPlace).toHaveBeenCalledWith("conversation", { actionId: 42 });

    // Ordinary visit carries no actionId.
    goPlace.mockClear();
    act(() => requestRiverPlace("conversation"));
    expect(goPlace).toHaveBeenCalledWith("conversation");

    // Synchronous full-screen view tag scopes strictly to the callback.
    expect(currentPlaceViewActionId()).toBeUndefined();
    const seen = withPlaceViewAction(99, () => currentPlaceViewActionId());
    expect(seen).toBe(99);
    expect(currentPlaceViewActionId()).toBeUndefined();
  });
});
