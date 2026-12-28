/** What the tests of the list of all places do on the real River in the shell's ground (all-in-river Story 4.1). */
import { fireEvent, screen, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, vi } from "vitest";
import { forgetLastPlaceForTest } from "@/components/graph-journey/places/places-list";
import {
  FACE_FILTER,
  FEATURE_STONE,
  OPEN_FILE,
  RIVER_MENU,
  SEARCH_ANSWER,
} from "@/components/graph-journey/pressed";
import { resetCoreClientForTest } from "@/lib/core";
import { publishedStore } from "@/lib/places/published";
import { resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { ROOM_SIZE_COOKIE, readRoomSizesForTest } from "@/lib/room/rooms";
import { bridgeHealthStore } from "@/lib/stores/bridge-health";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { draftsStore } from "@/lib/stores/drafts";
import { homeStore } from "@/lib/stores/home";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { focusAsInABrowser } from "./inert-focus";
import { innerStep, mayLeave } from "./river-in-the-shell-rig";

/** A map of 1440 x 900 on Linux for each test, and nothing of one test left for the next. */
export function onAWideMap(): void {
  beforeAll(() =>
    Promise.all(
      [FEATURE_STONE, FACE_FILTER, SEARCH_ANSWER, OPEN_FILE, RIVER_MENU].map((part) => part.load()),
    ),
  );
  focusAsInABrowser();
  const linux = platformStore.getState().desktop;
  beforeEach(() => {
    platformStore.setState({ desktop: { ...linux, chord: "linux" } as typeof linux });
    for (const [name, size] of [
      ["clientWidth", 1440],
      ["clientHeight", 900],
    ] as const) {
      vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
        return this.classList.contains("journey-plane") ? size : 0;
      });
    }
  });
  afterEach(() => {
    mayLeave.answer = null;
    innerStep.take = null;
    forgetLastPlaceForTest();
    platformStore.setState({ desktop: linux });
    publishedStore.setState({ places: [] });
    draftsStore.getState().clear();
    bridgeHealthStore.getState().reset();
    homeStore.getState().reset();
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
    primaryViewStore.setState({ view: "inbox" });
    resetRequestedPlaceForTest();
    resetCoreClientForTest();
    // biome-ignore lint/suspicious/noDocumentCookie: clearing room size cookie between tests
    document.cookie = `${ROOM_SIZE_COOKIE}=; path=/; max-age=0`;
    readRoomSizesForTest();
    vi.restoreAllMocks();
  });
}

export const button = () => screen.getByRole("button", { name: /^Places(?! (behind|ahead))/ });
export const list = () => screen.queryByRole("list", { name: "Places" });
/** The list's own button; the Back arrow in the bar has the same name while the list stands. */
export const ownBack = () => document.querySelector<HTMLElement>(".places-back") as HTMLElement;
export const openList = async () => {
  fireEvent.click(button());
  return screen.findByRole("list", { name: "Places" });
};
export const row = (name: RegExp | string) =>
  within(list() as HTMLElement).getByRole("button", { name }) as HTMLElement;
export const press = (key: string, more: Partial<KeyboardEventInit> = {}) =>
  fireEvent.keyDown(document.activeElement ?? document.body, { key, code: key, ...more });
/** What Enter does on a button that has the focus. */
export const enterRow = () => {
  const on = document.activeElement as HTMLElement;
  if (press("Enter")) fireEvent.click(on);
};
export const standsOn = () =>
  document.querySelector<HTMLElement>("[data-place-stone]")?.dataset.placeStone ?? null;
