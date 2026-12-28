import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import type { DesktopVm, ShellRegistryVm } from "@/lib/ipc/client";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import {
  type CapabilitiesState,
  capabilitiesStore,
  DEFAULT_CAPABILITIES,
} from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { hqHolderStore } from "@/lib/stores/hq-holder";
import { platformStore } from "@/lib/stores/platform";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";
import {
  currentRiverState,
  deriveRiverState,
  riverFailureStore,
  riverFlagsOwnNumberChords,
  riverGroundStore,
  shownActionShortcut,
  useRiverFlagsOwnNumberChords,
  useRiverState,
} from "./river-state";

const DESKTOP_CAPABILITIES: CapabilitiesState = {
  capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true },
  hydrated: true,
  applySnapshot: () => {},
};

function registryWithRiver(): ShellRegistryVm {
  const registry = shellRegistryStore.getState().registry;
  if (registry === null) {
    throw new Error("expected committed shell registry in setup");
  }
  return registry;
}

afterEach(() => {
  cleanup();
  riverFailureStore.getState().setFailed(false);
  riverGroundStore.getState().setMounted(false);
  platformStore.setState({ desktop: null });
  homeStore.getState().reset();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  accountStore.setState({ vm: NO_ACCOUNT, mirrorStatus: "pending", awaitingSubscription: true });
  hqHolderStore.setState({ holder: undefined, status: "pending" });
});

const withoutRiver = (registry: ShellRegistryVm): ShellRegistryVm => ({
  ...registry,
  views: registry.views.filter((view) => view.id !== "journey"),
});

describe("deriveRiverState (AR/AD-5, E01-REQ-11)", () => {
  it("returns not-yet while the shell registry has not answered yet", () => {
    expect(
      deriveRiverState({
        registry: null,
        capabilities: DESKTOP_CAPABILITIES,
        hiddenViews: [],
        failed: false,
        mayCome: true,
      }),
    ).toBe("not-yet");
    expect(
      deriveRiverState({
        registry: null,
        capabilities: DESKTOP_CAPABILITIES,
        hiddenViews: ["journey"],
        failed: true,
        mayCome: true,
      }),
    ).toBe("not-yet");
  });

  it("returns not-yet for a River that is only missing from the registry, and not-here once none can come", () => {
    const missing = {
      registry: withoutRiver(registryWithRiver()),
      capabilities: DESKTOP_CAPABILITIES,
      hiddenViews: [],
      failed: false,
    };
    expect(deriveRiverState({ ...missing, mayCome: true })).toBe("not-yet");
    expect(deriveRiverState({ ...missing, mayCome: false })).toBe("not-here");
    // Whoever hid it, or saw it fail, waits for nothing.
    expect(deriveRiverState({ ...missing, hiddenViews: ["journey"], mayCome: true })).toBe(
      "not-here",
    );
    expect(deriveRiverState({ ...missing, failed: true, mayCome: true })).toBe("not-here");
  });

  it("returns not-here when the River view is hidden by this device's home", () => {
    expect(
      deriveRiverState({
        registry: registryWithRiver(),
        capabilities: DESKTOP_CAPABILITIES,
        hiddenViews: ["journey"],
        failed: false,
        mayCome: true,
      }),
    ).toBe("not-here");
  });

  it("returns not-here when the River view's condition does not hold", () => {
    const registry = registryWithRiver();
    const gatedRiver: ShellRegistryVm = {
      ...registry,
      views: registry.views.map((view) =>
        view.id === "journey"
          ? { ...view, condition: { capability: "graphView", tier: null } }
          : view,
      ),
    };
    expect(
      deriveRiverState({
        registry: gatedRiver,
        capabilities: DESKTOP_CAPABILITIES,
        hiddenViews: [],
        failed: false,
        mayCome: true,
      }),
    ).toBe("not-here");
  });

  it("returns not-here when the River map has failed", () => {
    expect(
      deriveRiverState({
        registry: registryWithRiver(),
        capabilities: DESKTOP_CAPABILITIES,
        hiddenViews: [],
        failed: true,
        mayCome: true,
      }),
    ).toBe("not-here");
  });

  it("returns there when the River view is present and healthy", () => {
    expect(
      deriveRiverState({
        registry: registryWithRiver(),
        capabilities: DESKTOP_CAPABILITIES,
        hiddenViews: [],
        failed: false,
        mayCome: true,
      }),
    ).toBe("there");
  });
});

describe("useRiverState", () => {
  it("tracks registry readiness, home hiding, and map failure reactively", () => {
    const fullRegistry = registryWithRiver();
    capabilitiesStore.setState(DESKTOP_CAPABILITIES);
    shellRegistryStore.setState({ registry: null, failed: false });

    const { result } = renderHook(() => useRiverState());
    expect(result.current).toBe("not-yet");

    // The first answer, from before the drives are bound, and the one after it.
    act(() => shellRegistryStore.getState().applyRegistry(withoutRiver(fullRegistry)));
    expect(result.current).toBe("not-yet");
    act(() => shellRegistryStore.getState().applyRegistry(fullRegistry));
    expect(result.current).toBe("there");

    act(() => riverFailureStore.getState().setFailed(true));
    expect(result.current).toBe("not-here");

    act(() => riverFailureStore.getState().setFailed(false));
    expect(result.current).toBe("there");

    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["journey"] })));
    expect(result.current).toBe("not-here");

    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: [] })));
    expect(result.current).toBe("there");

    // It was there and went: nobody waits for that one.
    act(() => shellRegistryStore.getState().applyRegistry(withoutRiver(fullRegistry)));
    expect(result.current).toBe("not-here");
  });

  it("knows a device to which no drive can come by what Rust has told, and by nothing less", () => {
    capabilitiesStore.setState(DESKTOP_CAPABILITIES);
    shellRegistryStore.getState().applyRegistry(withoutRiver(registryWithRiver()));
    shellRegistryStore.setState({ hadRiver: false });
    const { result } = renderHook(() => useRiverState());
    const both = () => [result.current, currentRiverState()];
    expect(both()).toEqual(["not-yet", "not-yet"]);
    act(() => accountStore.getState().setSubscribedVm({ ...NO_ACCOUNT, revision: 1 }));
    // Without an account a device may still be paired with a server of agents.
    expect(both()).toEqual(["not-yet", "not-yet"]);
    act(() => hqHolderStore.getState().setHolder({ kind: "nobody" }));
    expect(both()).toEqual(["not-here", "not-here"]);
    act(() =>
      hqHolderStore
        .getState()
        .setHolder({ kind: "person", server: "https://a.example", actorId: "a", clientId: "c" }),
    );
    expect(both()).toEqual(["not-yet", "not-yet"]);
    act(() => hqHolderStore.getState().setHolder({ kind: "nobody" }));
    act(() =>
      accountStore.getState().setSubscribedVm({ ...NO_ACCOUNT, configured: true, revision: 2 }),
    );
    expect(both()).toEqual(["not-yet", "not-yet"]);
  });
});

describe("currentRiverState, riverFlagsOwnNumberChords, and shownActionShortcut (AR/AD-9)", () => {
  it("reads the River state synchronously and gates Linux Alt+1..5 only when River is there", () => {
    const fullRegistry = registryWithRiver();
    capabilitiesStore.setState(DESKTOP_CAPABILITIES);
    shellRegistryStore.setState({ registry: fullRegistry, failed: false });
    expect(currentRiverState()).toBe("there");

    // macOS / default: River flags never suppress ⌘1..5.
    riverGroundStore.getState().setMounted(true);
    platformStore.setState({ desktop: { chord: "apple" } as DesktopVm });
    expect(riverFlagsOwnNumberChords()).toBe(false);

    // Linux + River present + Ground mounted: flags own Alt+1..5.
    platformStore.setState({ desktop: { chord: "linux" } as DesktopVm });
    expect(riverFlagsOwnNumberChords()).toBe(true);

    // Linux + River present + Ground UNMOUNTED (Keeperbook/Companion/PhoneShell):
    // view chords stay live so Alt+1..5 never become dead keys.
    riverGroundStore.getState().setMounted(false);
    expect(riverFlagsOwnNumberChords()).toBe(false);
    riverGroundStore.getState().setMounted(true);
    expect(riverFlagsOwnNumberChords()).toBe(true);

    // Linux + River failed / hidden / absent / not-yet: view chords stay active.
    riverFailureStore.getState().setFailed(true);
    expect(currentRiverState()).toBe("not-here");
    expect(riverFlagsOwnNumberChords()).toBe(false);

    riverFailureStore.getState().setFailed(false);
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["journey"] }));
    expect(riverFlagsOwnNumberChords()).toBe(false);

    homeStore.getState().applyHome(homeVm({ hiddenViews: [] }));
    shellRegistryStore.setState({ registry: null, failed: false });
    expect(currentRiverState()).toBe("not-yet");
    expect(riverFlagsOwnNumberChords()).toBe(false);
  });

  it("reactively tracks riverFlagsOwnNumberChords via useRiverFlagsOwnNumberChords", () => {
    const fullRegistry = registryWithRiver();
    capabilitiesStore.setState(DESKTOP_CAPABILITIES);
    shellRegistryStore.setState({ registry: fullRegistry, failed: false });
    riverGroundStore.getState().setMounted(true);
    platformStore.setState({ desktop: { chord: "linux" } as DesktopVm });

    const { result } = renderHook(() => useRiverFlagsOwnNumberChords());
    expect(result.current).toBe(true);

    act(() => riverGroundStore.getState().setMounted(false));
    expect(result.current).toBe(false);

    act(() => riverGroundStore.getState().setMounted(true));
    expect(result.current).toBe(true);

    act(() => riverFailureStore.getState().setFailed(true));
    expect(result.current).toBe(false);

    act(() => riverFailureStore.getState().setFailed(false));
    expect(result.current).toBe(true);

    act(() => platformStore.setState({ desktop: { chord: "apple" } as DesktopVm }));
    expect(result.current).toBe(false);
  });

  it("withholds shortcut badges only for open-inbox..open-recording when flags own number chords", () => {
    for (const id of [
      "open-inbox",
      "open-archive",
      "open-approval",
      "open-bridges",
      "open-recording",
    ]) {
      expect(shownActionShortcut(id, "Alt+1", true)).toBeNull();
      expect(shownActionShortcut(id, "Alt+1", false)).toBe("Alt+1");
    }
    expect(shownActionShortcut("new-chat", "Alt+N", true)).toBe("Alt+N");
    expect(shownActionShortcut("open-river", null, true)).toBeNull();
  });
});
