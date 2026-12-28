/** The foot of the menu and the line at the right of the bar, on screen together: the same words, once each (all-in-river E04-REQ-02). */
import { act, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  encryptionPosture: async () => false,
  incognitoGetGlobal: async () => false,
  windowFullscreenGet: async () => false,
  filesSyncOverview: async () =>
    overviewFixture(domainFixture("garden", { drives: [driveFixture("main")] })),
}));

import { AppShell } from "@/components/layout/app-shell";
import NeedsLine from "@/lib/contributions/needs-line";
import { publishedStore } from "@/lib/places/published";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { accountStatusStore, OFFLINE_PILL_TEXT } from "@/lib/stores/account-status";
import { accountsStore } from "@/lib/stores/accounts";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { sideMenuStore } from "@/lib/stores/side-menu";
import { accountVm } from "@/test/account-fixture";
import { domainFixture, driveFixture, overviewFixture } from "@/test/drives-sync-fixture";
import { homeVm } from "@/test/home-vm";
import { giveShell } from "@/test/map-in-shell";
import { onAWideMap } from "@/test/places-list-rig";
import { rig, settle, shellWith } from "@/test/river-map-rig";
import { docFixture, placesFixture, placesPort } from "../../../dev/river-places-fixture";

onAWideMap();
afterEach(() => {
  accountStore.setState({ vm: NO_ACCOUNT });
  accountsStore.setState({ accounts: [] });
  accountStatusStore.getState().reset();
});

async function open() {
  accountsStore.getState().hydrateAll([
    {
      accountId: "a",
      userId: "@alice:example.org",
      homeserverUrl: "https://matrix.example.org/",
      hueIndex: 0,
      provider: "password",
    },
  ]);
  rig();
  const [recorded, ...others] = placesFixture(0);
  const places = [
    { ...recorded, reading: { tone: "quiet" as const, text: "10 saved" } },
    ...others,
  ];
  giveShell({ ...shellWith(placesPort(places, docFixture(0))), Line: NeedsLine });
  publishedStore.setState({ places });
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, notes: true },
    hydrated: true,
  });
  homeStore.getState().applyHome(homeVm());
  primaryViewStore.setState({ view: RIVER_VIEW });
  // The foot is the menu's, which is hidden until somebody asks for it.
  sideMenuStore.setState({ shown: true });
  render(<AppShell />);
  await screen.findByRole("list", { name: "All drives entries" });
  await settle();
  act(() => accountStatusStore.getState().setStatus("a", "online"));
}

/** How often each says `words`, by what a screen reader hears of it. */
const said = (words: string) => {
  const times = (within_: HTMLElement) =>
    within(within_)
      .queryAllByRole("status")
      .filter((one) => one.textContent === words).length;
  return {
    foot: times(screen.getByRole("navigation", { name: "Views" })),
    line: times(document.querySelector(".journey-topline > .needs-line") as HTMLElement),
  };
};

describe("the foot of the menu and the line", () => {
  it.each([
    ["needsSignIn", "Sign in again to keep your settings in sync."],
    ["blocked", "Your Acme account does not have the keeper role. Ask your administrator."],
    ["offline", "Offline. These settings are of yesterday."],
  ] as const)("say of a keeper account that is %s the same, once each", async (state, sentence) => {
    await open();
    expect(said(sentence)).toEqual({ foot: 0, line: 0 });
    act(() => accountStore.setState({ vm: accountVm({ state, sentence }) }));
    expect(said(sentence)).toEqual({ foot: 1, line: 1 });
    act(() => accountStore.setState({ vm: accountVm() }));
    expect(said(sentence)).toEqual({ foot: 0, line: 0 });
  });

  it("say that no chat can be reached the same, once each", async () => {
    await open();
    act(() => accountStatusStore.getState().setStatus("a", "offline"));
    expect(said(OFFLINE_PILL_TEXT)).toEqual({ foot: 1, line: 1 });
    act(() => accountStatusStore.getState().setStatus("a", "online"));
    expect(said(OFFLINE_PILL_TEXT)).toEqual({ foot: 0, line: 0 });
  });
});
