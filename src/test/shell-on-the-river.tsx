/**
 * keeper's real shell over the real River, as it comes up on a computer: what the tests of the side menu and of the bars without it
 * drive (all-in-river epic 4). Drives and places are fixtures. Whoever uses it puts `MapInShell` in the place of the shell's own
 * binding, `DesktopJourneyView`, and is `onAWideMap` (`places-list-rig.tsx`).
 */
import { fireEvent, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { PlacesList } from "@/components/graph-journey/places/places-list";
import type { JourneyShell } from "@/components/graph-journey/shell-port";
import { AppShell } from "@/components/layout/app-shell";
import { AccountsInOptions } from "@/lib/contributions/accounts-in-options";
import NeedsLine from "@/lib/contributions/needs-line";
import type { CapabilitiesVm } from "@/lib/ipc/client";
import { publishedStore, showPlaces } from "@/lib/places/published";
import { sideMenuKeys, toggleSideMenu } from "@/lib/side-menu";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { type PrimaryView, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  readSideMenuForTest,
  SIDE_MENU_COOKIE,
  showSideMenu,
  sideMenuStore,
} from "@/lib/stores/side-menu";
import { docFixture, placesFixture, placesPort } from "../../dev/river-places-fixture";
import { homeVm } from "./home-vm";
import { giveShell } from "./map-in-shell";
import { rig, shellWith } from "./river-map-rig";

/** The side menu as on a device where nobody chose anything, or where it was shown. */
export function sideMenuKept(shown = false): void {
  // biome-ignore lint/suspicious/noDocumentCookie: the jar is a test's own.
  document.cookie = `${SIDE_MENU_COOKIE}=; path=/; max-age=0`;
  if (shown) showSideMenu(true);
  readSideMenuForTest();
}

export interface ShellAsked {
  view?: PrimaryView;
  /** What this device's home hides. */
  hides?: string[];
  can?: Partial<CapabilitiesVm>;
  more?: Partial<JourneyShell>;
  /** Places beside the fixture's. */
  also?: PlaceVm[];
  drives?: Parameters<typeof rig>[0];
  beside?: ReactNode;
  /** Whether the map says what it shows, by which keeper knows that it has drawn. */
  says?: boolean;
}

/** Draws keeper, and does not wait for the map: the first drawing is what some of its tests are about. */
export function drawShell({
  view = RIVER_VIEW,
  hides = [],
  can = {},
  more = {},
  also = [],
  drives,
  beside,
  says = false,
}: ShellAsked = {}) {
  rig(drives);
  const [recorded, ...others] = placesFixture(0);
  // An ordinary day: the fixture's recording would have the line.
  const places = [
    { ...recorded, reading: { tone: "quiet" as const, text: "10 saved" } },
    ...others,
    ...also,
  ];
  const port = placesPort(places, docFixture(0));
  giveShell({
    ...shellWith(says ? { ...port, showing: showPlaces } : port),
    placesList: async () => PlacesList,
    Line: NeedsLine,
    Accounts: AccountsInOptions,
    sideMenu: {
      shown: () => sideMenuStore.getState().shown,
      toggle: toggleSideMenu,
      chord: sideMenuKeys,
    },
    ...more,
  });
  publishedStore.setState({ places });
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true, ...can },
    hydrated: true,
  });
  homeStore.getState().applyHome(homeVm({ hiddenViews: hides }));
  primaryViewStore.setState({ view });
  return render(
    <>
      <AppShell />
      {beside}
    </>,
  );
}

/** `timeout`: for the first of a file, which loads the map. */
export const mapStands = (timeout?: number) =>
  screen.findByRole("list", { name: "All drives entries" }, { timeout });
export const sideMenu = () => screen.queryByRole("navigation", { name: "Views" });

/** The chord of the side menu, as Linux sends it. */
export const menuChord = (on: Element = document.activeElement ?? document.body) =>
  fireEvent.keyDown(on, { key: "B", code: "KeyB", altKey: true, shiftKey: true });

const canHaveIt = (element: HTMLElement): boolean =>
  !element.hasAttribute("disabled") &&
  element.tabIndex >= 0 &&
  element.closest("[inert], [hidden]") === null;

/** By Tab alone to what `wanted` finds; jsdom moves no focus by it, so what Tab would reach is walked here in the page's order. */
export function tabTo(wanted: () => HTMLElement): HTMLElement {
  const to = wanted();
  const all = [
    ...document.querySelectorAll<HTMLElement>(
      "a[href], button, input, select, textarea, [tabindex]",
    ),
  ].filter(canHaveIt);
  const from = all.indexOf(document.activeElement as HTMLElement);
  for (const next of [...all.slice(from + 1), ...all.slice(0, from + 1)]) {
    next.focus();
    if (next === to && document.activeElement === to) return to;
  }
  throw new Error(`Tab does not reach ${to.outerHTML.slice(0, 120)}`);
}
