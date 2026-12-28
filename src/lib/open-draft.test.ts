/** The way to a draft that waits (all-in-river E03-REQ-04): the Drafts stone, or Approvals as ever. */
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const said = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast: Object.assign(said, { error: said }) }));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import type { PlatformDisclosureVm } from "@/lib/ipc/client";
import { openDraft } from "@/lib/open-draft";
import { leadTo } from "@/lib/places/leads";
import {
  requestedPlaceStore,
  resetRequestedPlaceForTest,
  useRequestedPlace,
} from "@/lib/places/requested-place";
import { riverFailureStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { draftsStoneStore, programRow } from "@/lib/stores/drafts-stone";
import { homeStore } from "@/lib/stores/hidden-views";
import { platformStore } from "@/lib/stores/platform";
import { holdViewDoor, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  proposedDraftsStore,
  resetDraftedForTest,
  rowsJustMoved,
} from "@/lib/stores/proposed-drafts";
import { homeVm } from "@/test/home-vm";

const PLACES = new Map([["drafts", { id: "drafts", title: "Drafts" } as PlaceVm]]);
const DESKTOP = { ...DEFAULT_CAPABILITIES, trayIcon: true };
const PHONE = { ...DEFAULT_CAPABILITIES, notes: true, shareOut: true };

const river = (goPlace: () => Promise<boolean>) =>
  renderHook(() => useRequestedPlace(PLACES, goPlace, false));
/** Where the person is, and what waits for them anywhere. */
const now = () => ({
  view: primaryViewStore.getState().view,
  stone: draftsStoneStore.getState().open,
  asked: requestedPlaceStore.getState().placeId,
  approvals: proposedDraftsStore.getState().opened,
});

beforeEach(() => {
  said.mockReset();
  resetRequestedPlaceForTest();
  resetDraftedForTest();
  draftsStoneStore.getState().leave();
  capabilitiesStore.getState().applySnapshot(DESKTOP);
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  homeStore.setState({ home: null, settled: true });
  riverFailureStore.getState().setFailed(false);
  primaryViewStore.setState({ view: "inbox" });
});
afterEach(() => {
  cleanup();
  resetRequestedPlaceForTest();
  draftsStoneStore.getState().leave();
  riverFailureStore.getState().setFailed(false);
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
});

describe("on a healthy desktop River", () => {
  it("lands on the stone with that draft open, and a press from before counts for nothing there", async () => {
    const goPlace = vi.fn(async () => true);
    river(goPlace);
    openDraft("d2");
    expect(goPlace).toHaveBeenCalledWith("drafts", { own: true });
    // Not before the person is there.
    expect(now().stone).toBeNull();
    await act(async () => {});
    expect(now()).toEqual({
      view: RIVER_VIEW,
      stone: programRow("d2"),
      asked: null,
      approvals: null,
    });
    expect(rowsJustMoved()).toBe(true);
  });

  it("is where the notice leads: to the one draft, or to all of several", async () => {
    const goPlace = vi.fn(async () => true);
    river(goPlace);
    const follow = async (id: string | null) => {
      const target = leadTo({ to: "drafts", id });
      act(() => target.to === "elsewhere" && target.run());
      await act(async () => {});
    };
    await follow(null);
    expect(goPlace).toHaveBeenCalledTimes(1);
    expect(now().stone).toBeNull();
    await follow("d1");
    expect(now().stone).toBe(programRow("d1"));
  });

  it("moves nothing and leaves nothing waiting when the person stays with an open file", async () => {
    river(async () => false);
    openDraft("d2");
    await act(async () => {});
    expect(now()).toMatchObject({ stone: null, asked: null, approvals: null });
  });

  it("moves nothing and leaves nothing waiting when the person stays in a room", async () => {
    primaryViewStore.setState({ view: "notes" });
    let go = () => {};
    const off = holdViewDoor((commit) => {
      go = commit;
    });
    try {
      const goPlace = vi.fn(async () => true);
      river(goPlace);
      openDraft("d2");
      await act(async () => {});
      expect(now()).toEqual({ view: "notes", stone: null, asked: null, approvals: null });
      expect(goPlace).not.toHaveBeenCalled();
      // And lands once it lets them go.
      await act(async () => go());
      expect(now()).toMatchObject({ view: RIVER_VIEW, stone: programRow("d2") });
    } finally {
      off();
    }
  });
});

describe("everywhere else", () => {
  it.each([
    ["the River failed", () => riverFailureStore.getState().setFailed(true)],
    [
      "River is hidden",
      () => homeStore.setState({ home: homeVm({ hiddenViews: ["journey"] }), settled: true }),
    ],
    [
      "it is a phone",
      () => {
        capabilitiesStore.getState().applySnapshot(PHONE);
        platformStore.setState({
          disclosure: { heading: "On this phone" } as PlatformDisclosureVm,
        });
      },
    ],
  ])("opens Approvals at the draft, as ever, where %s", (_, without) => {
    without();
    openDraft("d2");
    expect(now()).toEqual({ view: "approval", stone: null, asked: null, approvals: "d2" });
    primaryViewStore.setState({ view: "inbox" });
    openDraft(null);
    expect(primaryViewStore.getState().view).toBe("approval");
  });

  it("says that Approvals is hidden, and the person stays", () => {
    homeStore.setState({ home: homeVm({ hiddenViews: ["approval"] }), settled: true });
    openDraft("d2");
    expect(now()).toEqual({ view: "inbox", stone: null, asked: null, approvals: null });
    expect(said).toHaveBeenCalledTimes(1);
  });
});
