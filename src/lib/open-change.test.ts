/** The way to a proposed change (all-in-river story 4.5): the Changes stone, or Settings as ever. Nothing is decided by it. */
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("@/lib/open-setting", () => ({
  openChanges: vi.fn(),
  openSetting: vi.fn(),
  openProposedTexts: vi.fn(),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  wireProposalDecide: vi.fn(),
}));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { wireProposalDecide } from "@/lib/ipc/client";
import { openChanges, openSetting } from "@/lib/open-setting";
import { leadTo } from "@/lib/places/leads";
import { resetRequestedPlaceForTest, useRequestedPlace } from "@/lib/places/requested-place";
import { riverFailureStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { changesDrill } from "@/lib/stores/changes-stone";
import { homeStore } from "@/lib/stores/hidden-views";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";

const PLACES = new Map([["changes", { id: "changes", title: "Changes" } as PlaceVm]]);
const open = () => changesDrill.store.getState().at;
const follow = async (id: string | null) => {
  const target = leadTo({ to: "changes", id });
  act(() => target.to === "elsewhere" && target.run());
  await act(async () => {});
};

beforeEach(() => {
  vi.mocked(openChanges).mockClear();
  vi.mocked(openSetting).mockClear();
  resetRequestedPlaceForTest();
  changesDrill.leave();
  capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true });
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  homeStore.setState({ home: null, settled: true });
  riverFailureStore.getState().setFailed(false);
  primaryViewStore.setState({ view: "inbox" });
  settingsUiStore.getState().setSettingsOpen(false);
});
afterEach(() => {
  cleanup();
  resetRequestedPlaceForTest();
  changesDrill.leave();
  riverFailureStore.getState().setFailed(false);
  settingsUiStore.getState().setSettingsOpen(false);
});

it("opens the one change on its stone, resets a drilled change on null, and closes SettingsDialog", async () => {
  const goPlace = vi.fn(async () => true);
  renderHook(() => useRequestedPlace(PLACES, goPlace, false));
  await follow("p1");
  expect(open()).toBe("p1");
  // Opening the list (`null`) from SettingsDialog resets the prior drill and closes the modal.
  settingsUiStore.getState().setSettingsOpen(true);
  await follow(null);
  expect(goPlace).toHaveBeenCalledWith("changes", { own: true });
  expect(open()).toBeNull();
  expect(settingsUiStore.getState().settingsOpen).toBe(false);
  expect(openSetting).not.toHaveBeenCalled();
  expect(wireProposalDecide).not.toHaveBeenCalled();
});

it("opens nothing behind a person who stays", async () => {
  renderHook(() =>
    useRequestedPlace(
      PLACES,
      vi.fn(async () => false),
      false,
    ),
  );
  await follow("p1");
  expect(open()).toBeNull();
});

it("is Settings where the River failed, keeping the change id when one was asked", async () => {
  riverFailureStore.getState().setFailed(true);
  await follow("p1");
  expect(openChanges).toHaveBeenCalledWith(["p1"]);
  expect(openSetting).not.toHaveBeenCalled();
  expect(open()).toBeNull();
  await follow(null);
  expect(openSetting).toHaveBeenCalledWith("local-api");
});
