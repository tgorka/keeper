/**
 * Place leads and census Settings callers (all-in-river Epic 2, Story 2.2: E02-REQ-05 & E02-REQ-06).
 *
 * Verifies every `Lead` variant in `leads.ts` plus migrated census callers (`verify-device.ts`,
 * `pending-connection.ts`, `settings-door.ts`, `companion-load.ts`) route through `openSetting` /
 * `openProposedTexts` with exact destinations and zero stale state on refusal.
 */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { toCompanionSettings } from "@/components/agents-inside/settings-door";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { openCompanionSettings } from "@/components/workspace/companion-load";
import { riverFailureStore } from "@/lib/room/river-state";
import { accountsStore } from "@/lib/stores/accounts";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { askedChangesStore, CHANGE_LED_TO } from "@/lib/stores/asked-changes";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { encryptionStatusStore } from "@/lib/stores/encryption-status";
import { homeStore } from "@/lib/stores/hidden-views";
import {
  clearPendingConnection,
  leadToNewGoogleConnection,
  pendingConnectionStore,
} from "@/lib/stores/pending-connection";
import { platformStore } from "@/lib/stores/platform";
import {
  holdViewDoor,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import {
  askedTextsStore,
  proposedTextsStoneStore,
  resetProposedTextsStoneForTest,
} from "@/lib/stores/proposed-texts";
import { settingsStoneStore } from "@/lib/stores/settings-stone";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { openDeviceVerification } from "@/lib/verify-device";
import { homeVm } from "@/test/home-vm";
import { leadTo } from "./leads";
import {
  type LocatedRiverNode,
  resetRequestedPlaceForTest,
  useRequestedNode,
  useRequestedPlace,
} from "./requested-place";

const DESKTOP = { ...DEFAULT_CAPABILITIES, trayIcon: true };
const SETTINGS_PLACES = new Map<string, PlaceVm>([
  ["settings", { id: "settings", title: "Settings" } as PlaceVm],
]);

beforeEach(() => {
  resetRequestedPlaceForTest();
  resetProposedTextsStoneForTest();
  clearPendingConnection();
  settingsStoneStore.getState().reset();
  settingsUiStore.getState().clearReveal();
  capabilitiesStore.getState().applySnapshot(DESKTOP);
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  homeStore.setState({ home: null, settled: true });
  riverFailureStore.getState().setFailed(false);
  primaryViewStore.setState({ view: "inbox" });
  accountsStore.setState({ accounts: [] });
  encryptionStatusStore.setState({ statuses: {} });
});

afterEach(() => {
  resetRequestedPlaceForTest();
  resetProposedTextsStoneForTest();
  clearPendingConnection();
  settingsStoneStore.getState().reset();
  settingsUiStore.getState().clearReveal();
});

describe("leadTo (E02-REQ-05 & E02-REQ-06)", () => {
  it("routes stone section leads (voice, notifications) to the own Settings stone", async () => {
    const goPlace = vi.fn(async () => true);
    const { unmount } = renderHook(() => useRequestedPlace(SETTINGS_PLACES, goPlace, false));

    const voice = leadTo({ to: "section", section: "voice" });
    expect(voice.to).toBe("elsewhere");
    if (voice.to === "elsewhere") voice.run();
    await act(async () => {});

    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(goPlace).toHaveBeenCalledWith("settings", { own: true });
    expect(settingsStoneStore.getState()).toMatchObject({
      category: "agents",
      focusSection: "voice",
      focusId: null,
    });
    expect(settingsUiStore.getState().reveal).toBeNull();
    unmount();
  });

  it("routes room section leads (jobs, about, local-api) to the Settings room with clean cancel", () => {
    const release = holdViewDoor(() => {});
    try {
      primaryViewStore.setState({ view: "notes" });
      const jobs = leadTo({ to: "section", section: "jobs" });
      if (jobs.to === "elsewhere") jobs.run();
      // Refused by holdViewDoor: zero stale reveal!
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(settingsUiStore.getState().reveal).toBeNull();
    } finally {
      release();
    }

    const about = leadTo({ to: "section", section: "about" });
    if (about.to === "elsewhere") about.run();
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "about", focusId: null });
  });

  it("routes the changes that wait to the first of them, and asks for nothing where the person stays", () => {
    const run = () => {
      const target = leadTo({ to: "changes", ids: ["p1", "p2"] });
      if (target.to === "elsewhere") target.run();
    };
    const release = holdViewDoor(() => {});
    try {
      primaryViewStore.setState({ view: "notes" });
      run();
      expect(askedChangesStore.getState().ids).toBeNull();
      expect(settingsUiStore.getState().reveal).toBeNull();
    } finally {
      release();
    }
    run();
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(askedChangesStore.getState().ids).toEqual(["p1", "p2"]);
    expect(settingsUiStore.getState().reveal).toEqual({
      section: "local-api",
      focusId: CHANGE_LED_TO,
    });
    askedChangesStore.setState({ ids: null });
  });

  it("routes texts leads directly to the folder's stone on the River without opening Settings", async () => {
    const located: LocatedRiverNode = {
      server: "https://hq.example",
      domain: "alpha",
      node: "m-study",
      title: "study",
    };
    const goNode = vi.fn(async () => located);
    const { unmount } = renderHook(() => useRequestedNode(goNode, false));

    const target = leadTo({
      to: "texts",
      folder: "m-study",
      domain: "alpha",
      server: "https://hq.example",
      link: "keeper://d/alpha/node/m-study",
      title: "study",
    });
    if (target.to === "elsewhere") target.run();
    await act(async () => {});

    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(goNode).toHaveBeenCalledWith("keeper://d/alpha/node/m-study", expect.any(Function));
    expect(proposedTextsStoneStore.getState().openFolder).toEqual({
      server: "https://hq.example",
      domain: "alpha",
      folder: "m-study",
      title: "study",
    });
    expect(askedTextsStore.getState().folder).toBeNull();
    expect(settingsUiStore.getState().reveal).toBeNull();
    unmount();
  });

  it("falls back to Settings › Local socket when River is unavailable, keeping cancel clean", () => {
    riverFailureStore.getState().setFailed(true);
    const target = leadTo({ to: "texts", folder: "m-study", domain: "alpha" });
    if (target.to === "elsewhere") target.run();
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(askedTextsStore.getState().folder).toBe("m-study");
    expect(settingsUiStore.getState().reveal).toEqual({
      section: "local-api",
      focusId: "proposed-texts-m-study",
    });
  });

  it("defers agent session selection until goToView commits", () => {
    const select = vi.spyOn(agentSessionsStore.getState(), "select");
    const release = holdViewDoor(() => {});
    try {
      primaryViewStore.setState({ view: "notes" });
      const target = leadTo({ to: "session", database: "alpha", sessionId: "s-1" });
      if (target.to === "elsewhere") target.run();
      expect(select).not.toHaveBeenCalled();
    } finally {
      release();
      select.mockRestore();
    }
  });
});

describe("migrated census Settings callers", () => {
  it("routes verify-device fallback to Settings › Encryption and respects holdViewDoor", () => {
    const release = holdViewDoor(() => {});
    try {
      primaryViewStore.setState({ view: "notes" });
      openDeviceVerification();
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(settingsUiStore.getState().reveal).toBeNull();
    } finally {
      release();
    }

    openDeviceVerification();
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "encryption", focusId: null });
  });

  it("routes pending Google connection to Settings › Connections without leaving stale draft on cancel or hidden Settings", () => {
    const draft = {
      domain: "alpha",
      provider: "google" as const,
      include: "file:abc",
      address: "https://docs.google.com/document/d/abc",
      googleKind: "file" as const,
    };

    // Hidden Settings refuses with zero mutation.
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["settings"] }));
    expect(leadToNewGoogleConnection(draft)).toBe(false);
    expect(pendingConnectionStore.getState().draft).toBeNull();
    expect(settingsUiStore.getState().reveal).toBeNull();
    homeStore.setState({ home: null, settled: true });

    // holdViewDoor refuses: zero stale draft or reveal.
    let approve: (() => void) | null = null;
    const release = holdViewDoor((go) => {
      approve = go;
    });
    try {
      primaryViewStore.setState({ view: "notes" as PrimaryView });
      expect(leadToNewGoogleConnection(draft)).toBe(true);
      expect(pendingConnectionStore.getState().draft).toBeNull();
      expect(settingsUiStore.getState().reveal).toBeNull();

      (approve as (() => void) | null)?.();
      expect(primaryViewStore.getState().view).toBe("settings");
      expect(pendingConnectionStore.getState().draft).toEqual(draft);
      expect(settingsUiStore.getState().reveal).toEqual({ section: "connections", focusId: null });
    } finally {
      release();
    }
  });

  it("routes both Companion settings doors through openSetting('companion')", () => {
    toCompanionSettings();
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "companion", focusId: null });

    primaryViewStore.setState({ view: "inbox" });
    settingsUiStore.getState().clearReveal();

    openCompanionSettings();
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "companion", focusId: null });
  });
});
