/**
 * Unified Settings & proposed-texts router (all-in-river Epic 2, Story 2.2: E02-REQ-05 & E02-REQ-06).
 *
 * Covers every registered stone section (11) and room section (18), hidden Settings refusal with
 * zero state mutation, `own: true` arrival (bypassing org `settings/` folders), both refusal gates
 * (`holdViewDoor` and `file.leave`), River-absent / failed / reduced-capability fallbacks, and
 * `openProposedTexts` landing on a folder stone without Settings (plus Settings fallback).
 */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { openProposedTexts, openSetting } from "@/lib/open-setting";
import {
  type LocatedRiverNode,
  requestedNodeStore,
  requestedPlaceStore,
  requestRiverNode,
  resetRequestedPlaceForTest,
  useRequestedNode,
  useRequestedPlace,
} from "@/lib/places/requested-place";
import { riverFailureStore } from "@/lib/room/river-state";
import { categoryOf, type SettingsSectionId } from "@/lib/settings-categories";
import { SETTINGS_SURFACE } from "@/lib/settings-surface";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/hidden-views";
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
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";

const DESKTOP = { ...DEFAULT_CAPABILITIES, trayIcon: true };
const PHONE = { ...DEFAULT_CAPABILITIES, notes: true, shareOut: true };

const STONE_SECTIONS = (Object.keys(SETTINGS_SURFACE) as SettingsSectionId[]).filter(
  (id) => SETTINGS_SURFACE[id] === "stone",
);
const ROOM_SECTIONS = (Object.keys(SETTINGS_SURFACE) as SettingsSectionId[]).filter(
  (id) => SETTINGS_SURFACE[id] === "room",
);

const SETTINGS_PLACE = {
  id: "settings",
  title: "Settings",
  folders: ["keeper://d/orgdrive/node/org-settings"],
} as unknown as PlaceVm;

const PLACES = new Map<string, PlaceVm>([["settings", SETTINGS_PLACE]]);

function registryWithoutJourney(): ShellRegistryVm {
  const current = shellRegistryStore.getState().registry;
  if (current === null) throw new Error("expected shell registry");
  return { ...current, views: current.views.filter((v) => v.id !== "journey") };
}

beforeEach(() => {
  resetRequestedPlaceForTest();
  resetProposedTextsStoneForTest();
  settingsStoneStore.getState().reset();
  settingsUiStore.getState().clearReveal();
  settingsUiStore.getState().setSettingsOpen(false);
  capabilitiesStore.getState().applySnapshot(DESKTOP);
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  homeStore.setState({ home: null, settled: true });
  riverFailureStore.getState().setFailed(false);
  primaryViewStore.setState({ view: "inbox" });
});

afterEach(() => {
  resetRequestedPlaceForTest();
  resetProposedTextsStoneForTest();
  settingsStoneStore.getState().reset();
  settingsUiStore.getState().clearReveal();
});

describe("openSetting (E02-REQ-05)", () => {
  it.each(
    STONE_SECTIONS,
  )("routes stone section %s to the own Settings stone (`own: true`) drilled into its category", async (section) => {
    const goPlace = vi.fn(async () => true);
    const { unmount } = renderHook(() => useRequestedPlace(PLACES, goPlace, false));

    expect(openSetting(section, "target-field")).toBe(true);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(goPlace).toHaveBeenCalledWith("settings", { own: true });

    await act(async () => {});

    expect(settingsStoneStore.getState()).toMatchObject({
      category: categoryOf(section),
      returnRow: `category:${categoryOf(section)}`,
      focusSection: section,
      focusId: "target-field",
    });
    expect(settingsUiStore.getState().reveal).toBeNull();
    unmount();
  });

  it.each(
    ROOM_SECTIONS,
  )("routes room section %s to the Settings room over the River with revealSection", (section) => {
    expect(openSetting(section, "room-field")).toBe(true);
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({
      section,
      focusId: "room-field",
    });
    expect(settingsStoneStore.getState().category).toBeNull();
    expect(requestedPlaceStore.getState().placeId).toBeNull();
  });

  it("refuses with zero state mutation when Settings is hidden by this device's home", () => {
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["settings"] }));
    const onCommit = vi.fn();

    expect(openSetting("voice", "wake-toggle", onCommit)).toBe(false);
    expect(openSetting("sync", "sync-field", onCommit)).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(settingsUiStore.getState().reveal).toBeNull();
    expect(settingsStoneStore.getState().category).toBeNull();
    expect(settingsStoneStore.getState().focusSection).toBeNull();
    expect(requestedPlaceStore.getState().placeId).toBeNull();
    expect(onCommit).not.toHaveBeenCalled();
  });

  it("leaves zero stale state when a dirty room's holdViewDoor refuses a room section", () => {
    let approve: (() => void) | null = null;
    const release = holdViewDoor((go) => {
      approve = go;
    });
    const onCommit = vi.fn();
    try {
      primaryViewStore.setState({ view: "notes" });

      expect(openSetting("connections", "google-form", onCommit)).toBe(true);
      // Refused / pending: nothing mutated yet!
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(settingsUiStore.getState().reveal).toBeNull();
      expect(onCommit).not.toHaveBeenCalled();

      // Only once approved does it commit view + onCommit + revealSection.
      (approve as (() => void) | null)?.();
      expect(primaryViewStore.getState().view).toBe("settings");
      expect(onCommit).toHaveBeenCalledTimes(1);
      expect(settingsUiStore.getState().reveal).toEqual({
        section: "connections",
        focusId: "google-form",
      });
    } finally {
      release();
    }
  });

  it("leaves zero stale state when holdViewDoor refuses a stone section", async () => {
    let approve: (() => void) | null = null;
    const release = holdViewDoor((go) => {
      approve = go;
    });
    const goPlace = vi.fn(async () => true);
    const { unmount } = renderHook(() => useRequestedPlace(PLACES, goPlace, false));
    try {
      primaryViewStore.setState({ view: "notes" });

      expect(openSetting("notes-search")).toBe(true);
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(requestedPlaceStore.getState().placeId).toBeNull();
      expect(settingsStoneStore.getState().category).toBeNull();
      expect(goPlace).not.toHaveBeenCalled();

      (approve as (() => void) | null)?.();
      await act(async () => {});
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(goPlace).toHaveBeenCalledWith("settings", { own: true });
      expect(settingsStoneStore.getState()).toMatchObject({
        category: "notes",
        focusSection: "notes-search",
      });
    } finally {
      unmount();
      release();
    }
  });

  it("leaves zero stale settingsStoneStore state when file.leave refuses goPlace on the River", async () => {
    const goPlace = vi.fn(async () => false);
    const { unmount } = renderHook(() => useRequestedPlace(PLACES, goPlace, false));

    primaryViewStore.setState({ view: RIVER_VIEW });
    expect(openSetting("voice", "voice-toggle")).toBe(true);
    expect(goPlace).toHaveBeenCalledWith("settings", { own: true });

    await act(async () => {});

    expect(settingsStoneStore.getState().category).toBeNull();
    expect(settingsStoneStore.getState().focusSection).toBeNull();
    expect(settingsStoneStore.getState().focusId).toBeNull();
    expect(requestedPlaceStore.getState().placeId).toBeNull();
    unmount();
  });

  it("falls back cleanly to SettingsPane without parking a River listener when River is failed, hidden, absent, or reduced-capability", () => {
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;

    // 1. River failed (`currentRiverState() === "not-here"`).
    riverFailureStore.getState().setFailed(true);
    expect(openSetting("voice", "v-id")).toBe(true);
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "voice", focusId: "v-id" });
    expect(requestedPlaceStore.getState().placeId).toBeNull();
    riverFailureStore.getState().setFailed(false);

    // 2. River hidden by home.
    primaryViewStore.setState({ view: "inbox" });
    settingsUiStore.getState().clearReveal();
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["journey"] }));
    expect(openSetting("notifications")).toBe(true);
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "notifications", focusId: null });
    expect(requestedPlaceStore.getState().placeId).toBeNull();
    homeStore.setState({ home: null, settled: true });

    // 3. River absent from registry (and later joining must NOT hijack view).
    primaryViewStore.setState({ view: "inbox" });
    settingsUiStore.getState().clearReveal();
    shellRegistryStore.getState().applyRegistry(registryWithoutJourney());
    try {
      expect(openSetting("device-name")).toBe(true);
      expect(primaryViewStore.getState().view).toBe("settings");
      expect(settingsUiStore.getState().reveal).toEqual({
        section: "device-name",
        focusId: null,
      });
      expect(requestedPlaceStore.getState().placeId).toBeNull();
      // Re-applying registry must not switch back to RIVER_VIEW (no parked listener!).
      shellRegistryStore.getState().applyRegistry(full);
      expect(primaryViewStore.getState().view).toBe("settings");
    } finally {
      shellRegistryStore.getState().applyRegistry(full);
    }

    // 4. Reduced-capability mobile/phone build.
    primaryViewStore.setState({ view: "inbox" });
    settingsUiStore.getState().clearReveal();
    capabilitiesStore.getState().applySnapshot(PHONE);
    expect(openSetting("privacy")).toBe(true);
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "privacy", focusId: null });
    expect(requestedPlaceStore.getState().placeId).toBeNull();

    // 5. Tablet build (`disclosure !== null`).
    primaryViewStore.setState({ view: "inbox" });
    settingsUiStore.getState().clearReveal();
    capabilitiesStore.getState().applySnapshot(DESKTOP);
    platformStore.setState({
      desktop: null,
      disclosure: { title: "On this tablet", body: "" } as never,
      tablet: true,
    });
    expect(openSetting("storage")).toBe(true);
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "storage", focusId: null });
  });
});

describe("openProposedTexts (E02-REQ-06)", () => {
  it("lands directly on the folder's stone and opens inline review without opening Settings", async () => {
    const located: LocatedRiverNode = {
      server: "https://hq.example",
      domain: "alpha",
      node: "m-study",
      title: "study",
    };
    const goNode = vi.fn(async () => located);
    const { unmount } = renderHook(() => useRequestedNode(goNode, false));

    // Even when Settings is hidden, the folder stone works without Settings (E02-REQ-06).
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["settings"] }));
    expect(
      openProposedTexts({
        folder: "m-study",
        domain: "alpha",
        server: "https://hq.example",
        link: "keeper://d/alpha/node/m-study",
        title: "study",
      }),
    ).toBe(true);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(goNode).toHaveBeenCalledWith("keeper://d/alpha/node/m-study", expect.any(Function));

    await act(async () => {});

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

  it("never decides for another server's drive of the same name: Settings has them", async () => {
    const goNode = vi.fn(async () => ({
      server: "https://other.example",
      domain: "alpha",
      node: "m-study",
      title: "study",
    }));
    const { unmount } = renderHook(() => useRequestedNode(goNode, false));
    openProposedTexts({ folder: "m-study", domain: "alpha", server: "https://hq.example" });
    await act(async () => {});
    expect(proposedTextsStoneStore.getState().openFolder).toBeNull();
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(askedTextsStore.getState().folder).toBe("m-study");
    unmount();
  });

  it("has the texts in Settings where the map does not know their folder", async () => {
    let ask = 0;
    const { unmount } = renderHook(() =>
      useRequestedNode(async (_, onMissing) => {
        ask += 1;
        const mine = ask;
        // The second is overtaken by a third before the map says so.
        if (mine === 2) requestRiverNode("keeper://d/alpha/node/m-other");
        if (mine < 3) onMissing?.();
        return null;
      }, false),
    );
    const lead = { folder: "m-study", domain: "alpha", server: "https://hq.example" };
    openProposedTexts(lead);
    await act(async () => {});
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(askedTextsStore.getState().folder).toBe("m-study");

    askedTextsStore.setState({ folder: null });
    primaryViewStore.setState({ view: RIVER_VIEW });
    openProposedTexts(lead);
    await act(async () => {});
    expect(ask).toBe(3);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(askedTextsStore.getState().folder).toBeNull();
    unmount();
  });

  it("leaves zero stale openFolder when holdViewDoor or file.leave refuses", async () => {
    // 1. holdViewDoor refuses:
    const release = holdViewDoor(() => {});
    try {
      primaryViewStore.setState({ view: "notes" });
      expect(
        openProposedTexts({
          folder: "m-study",
          domain: "alpha",
          server: "https://hq.example",
          link: "keeper://d/alpha/node/m-study",
        }),
      ).toBe(true);
      expect(requestedNodeStore.getState().link).toBeNull();
      expect(proposedTextsStoneStore.getState().openFolder).toBeNull();
    } finally {
      release();
    }

    // 2. file.leave refuses on the River:
    const goNode = vi.fn(async () => null);
    const { unmount } = renderHook(() => useRequestedNode(goNode, false));
    primaryViewStore.setState({ view: RIVER_VIEW });
    expect(
      openProposedTexts({
        folder: "m-study",
        domain: "alpha",
        server: "https://hq.example",
      }),
    ).toBe(true);
    await act(async () => {});
    expect(goNode).toHaveBeenCalledWith("keeper://d/alpha/node/m-study", expect.any(Function));
    expect(proposedTextsStoneStore.getState().openFolder).toBeNull();
    unmount();
  });

  it("falls back to Settings › Local socket inside onCommit when River is absent or no domain/link is given", () => {
    // River failed: falls back to Settings.
    riverFailureStore.getState().setFailed(true);
    let approve: (() => void) | null = null;
    const release = holdViewDoor((go) => {
      approve = go;
    });
    try {
      primaryViewStore.setState({ view: "notes" });
      expect(openProposedTexts({ folder: "m-study", domain: "alpha" })).toBe(true);
      // Not committed yet: zero stale askedTextsStore or reveal!
      expect(askedTextsStore.getState().folder).toBeNull();
      expect(settingsUiStore.getState().reveal).toBeNull();

      (approve as (() => void) | null)?.();
      expect(primaryViewStore.getState().view).toBe("settings");
      expect(askedTextsStore.getState().folder).toBe("m-study");
      expect(settingsUiStore.getState().reveal).toEqual({
        section: "local-api",
        focusId: "proposed-texts-m-study",
      });
    } finally {
      release();
    }

    // No domain or link: falls back cleanly to Settings, respecting hidden Settings.
    riverFailureStore.getState().setFailed(false);
    resetProposedTextsStoneForTest();
    settingsUiStore.getState().clearReveal();
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["settings"] }));
    primaryViewStore.setState({ view: "inbox" as PrimaryView });
    expect(openProposedTexts({ folder: "m-study" })).toBe(false);
    expect(askedTextsStore.getState().folder).toBeNull();
    expect(settingsUiStore.getState().reveal).toBeNull();
  });
});
