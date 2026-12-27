/**
 * The home mirror (makidrive home, E01-REQ-04, INV-3): the hidden views, and leaving one whoever
 * set it, in the same step.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { riverFailureStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import { hiddenViews, homeSettled, homeStore } from "@/lib/stores/home";
import {
  COMPANION_VIEW,
  holdViewDoor,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm, noOrganisation } from "@/test/home-vm";

const view = () => primaryViewStore.getState().view;
const setView = primaryViewStore.getState().setView;
const hide = (...ids: string[]) => homeStore.getState().applyHome(homeVm({ hiddenViews: ids }));

beforeEach(() => {
  homeStore.getState().reset();
  capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, notes: true });
  setView("inbox");
});

describe("before a home, and without an organisation (INV-3)", () => {
  it("hides Home alone and stays on Chats", () => {
    expect(hiddenViews()).toEqual(["home"]);
    expect(view()).toBe("inbox");
    homeStore.getState().applyHome(noOrganisation());
    expect(hiddenViews()).toEqual(["home"]);
    expect(view()).toBe("inbox");
  });

  it("leaves Home when the device leaves its organisation", () => {
    hide("inbox", "archive");
    expect(view()).toBe("home");
    homeStore.getState().applyHome(noOrganisation());
    expect(view()).toBe("inbox");
  });

  it("leaves a view a capability leaves out alone, as today", () => {
    setView("recording");
    expect(view()).toBe("recording");
    hide("graph");
    expect(view()).toBe("recording");
  });
});

describe("a hidden view is left for the first present one (E01-REQ-04)", () => {
  it("when it is hidden while on screen", () => {
    setView("notes");
    hide("notes");
    expect(view()).toBe("home");
  });

  it("when Chats, the view keeper starts on, is hidden", () => {
    hide("inbox", "archive");
    expect(view()).toBe("home");
    capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, notes: true });
    expect(view()).toBe("home");
  });

  it("but one that is asked for leaves the person where they are", () => {
    hide("graph");
    setView("settings");
    setView("graph");
    expect(view()).toBe("settings");
    // Hidden itself, that view is left for the first present one as ever.
    hide("graph", "settings");
    expect(view()).toBe("home");
  });

  it("when a capability leaves the view out and Chats is hidden", () => {
    hide("inbox", "archive");
    setView("recording");
    expect(view()).toBe("home");
    setView("notes");
    expect(view()).toBe("notes");
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    expect(view()).toBe("home");
  });

  it("when the registry arrives after the home", () => {
    const registry = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.setState({ registry: null });
    hide("inbox", "archive");
    expect(view()).toBe("inbox");
    shellRegistryStore.getState().applyRegistry(registry);
    expect(view()).toBe("home");
  });

  it("and stays on the view on screen when the feature is shown again", () => {
    hide("inbox", "archive");
    hide();
    expect(view()).toBe("home");
    setView("inbox");
    expect(view()).toBe("inbox");
  });
});

describe("presentViews", () => {
  it("leaves out the hidden views and keeps the host order, Home first", () => {
    const { registry } = shellRegistryStore.getState();
    const all = presentViews(registry, capabilitiesStore.getState(), []).map((entry) => entry.id);
    expect(all[0]).toBe("home");
    expect(all).toContain("inbox");
    const left = presentViews(registry, capabilitiesStore.getState(), ["inbox", "files"]);
    expect(left.map((entry) => entry.id)).toEqual(
      all.filter((id) => id !== "inbox" && id !== "files"),
    );
  });
});

describe("homeSettled", () => {
  it("resolves with the first home, or when keeper stops waiting for one", async () => {
    for (const settle of [() => hide(), () => homeStore.getState().settle()]) {
      homeStore.getState().reset();
      let settled = false;
      const waiting = homeSettled().then(() => {
        settled = true;
      });
      await Promise.resolve();
      expect(settled).toBe(false);
      settle();
      await waiting;
      await homeSettled();
    }
  });
});

describe("the companion's own view, which no module contributes (D-120)", () => {
  const stands = (companionInside: boolean) => {
    resetCompanionInsideForTest({ main: true });
    capabilitiesStore
      .getState()
      .applySnapshot({ ...DEFAULT_CAPABILITIES, notes: true, companionInside });
  };
  afterEach(() => resetCompanionInsideForTest());

  it("stands with Chats hidden while the shell can lay its client, and is left when it cannot", () => {
    stands(true);
    hide("inbox");
    setView("notes");
    setView(COMPANION_VIEW);
    expect(view()).toBe(COMPANION_VIEW);
    setView("inbox");
    expect(view()).toBe(COMPANION_VIEW);
    stands(false);
    expect(view()).not.toBe(COMPANION_VIEW);
    setView(COMPANION_VIEW);
    expect(view()).not.toBe(COMPANION_VIEW);
  });
});

describe("desktop hidden view returns to the River when present (E01-REQ-08)", () => {
  beforeEach(() => {
    riverFailureStore.getState().setFailed(false);
    capabilitiesStore.getState().applySnapshot({
      ...DEFAULT_CAPABILITIES,
      trayIcon: true,
      notes: true,
    });
    setView("inbox");
  });

  afterEach(() => {
    riverFailureStore.getState().setFailed(false);
  });

  it("closes a hidden room back to the River map when River is present and healthy", () => {
    setView("notes");
    hide("notes");
    expect(view()).toBe(RIVER_VIEW);

    setView("files");
    hide("files");
    expect(view()).toBe(RIVER_VIEW);
  });

  it("keeps the person on a non-hidden view when a hidden view is requested", () => {
    hide("graph");
    setView("settings");
    setView("graph");
    expect(view()).toBe("settings");

    // Once the current view itself is hidden, returns to the River.
    hide("graph", "settings");
    expect(view()).toBe(RIVER_VIEW);
  });

  it("falls back to the first present view when River is hidden, absent, or failed", () => {
    setView("notes");
    hide("notes", RIVER_VIEW);
    expect(view()).toBe("home");

    hide();
    setView("notes");
    riverFailureStore.getState().setFailed(true);
    hide("notes");
    expect(view()).toBe("home");

    riverFailureStore.getState().setFailed(false);
    hide();
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.setState({
      registry: { ...full, views: full.views.filter((v) => v.id !== RIVER_VIEW) },
      failed: false,
    });
    setView("notes");
    hide("notes");
    expect(view()).toBe("home");
  });

  it("forcibly evicts a hidden room synchronously to the River even with a pending/refusing holdViewDoor, flushing drafts (R3)", () => {
    setView("notes");
    const field = document.createElement("textarea");
    const blurredAt: string[] = [];
    field.addEventListener("blur", () => blurredAt.push(primaryViewStore.getState().view));
    document.body.append(field);
    field.focus();

    // A refusing/pending door (simulating an async beforeLeave guard) must NOT block
    // forced eviction when the home hides the standing room.
    let doorCalls = 0;
    const release = holdViewDoor(() => {
      doorCalls += 1;
    });
    try {
      hide("notes");
      expect(view()).toBe(RIVER_VIEW);
      expect(doorCalls).toBe(0);
      expect(blurredAt).toEqual(["notes"]);
    } finally {
      release();
      field.remove();
    }
  });
});
