import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import {
  type CapabilitiesState,
  capabilitiesStore,
  DEFAULT_CAPABILITIES,
} from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";
import { deriveRiverState, riverFailureStore, useRiverState } from "./river-state";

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
  homeStore.getState().reset();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
});

describe("deriveRiverState (AR/AD-5, E01-REQ-11)", () => {
  it("returns not-yet while the shell registry has not answered yet", () => {
    expect(
      deriveRiverState({
        registry: null,
        capabilities: DESKTOP_CAPABILITIES,
        hiddenViews: [],
        failed: false,
      }),
    ).toBe("not-yet");
    expect(
      deriveRiverState({
        registry: null,
        capabilities: DESKTOP_CAPABILITIES,
        hiddenViews: ["journey"],
        failed: true,
      }),
    ).toBe("not-yet");
  });

  it("returns not-here when the River view is absent from the registry", () => {
    const registry = registryWithRiver();
    const withoutRiver: ShellRegistryVm = {
      ...registry,
      views: registry.views.filter((view) => view.id !== "journey"),
    };
    expect(
      deriveRiverState({
        registry: withoutRiver,
        capabilities: DESKTOP_CAPABILITIES,
        hiddenViews: [],
        failed: false,
      }),
    ).toBe("not-here");
  });

  it("returns not-here when the River view is hidden by this device's home", () => {
    expect(
      deriveRiverState({
        registry: registryWithRiver(),
        capabilities: DESKTOP_CAPABILITIES,
        hiddenViews: ["journey"],
        failed: false,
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

    act(() => shellRegistryStore.setState({ registry: fullRegistry, failed: false }));
    expect(result.current).toBe("there");

    act(() => riverFailureStore.getState().setFailed(true));
    expect(result.current).toBe("not-here");

    act(() => riverFailureStore.getState().setFailed(false));
    expect(result.current).toBe("there");

    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["journey"] })));
    expect(result.current).toBe("not-here");

    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: [] })));
    expect(result.current).toBe("there");

    act(() =>
      shellRegistryStore.setState({
        registry: {
          ...fullRegistry,
          views: fullRegistry.views.filter((view) => view.id !== "journey"),
        },
        failed: false,
      }),
    );
    expect(result.current).toBe("not-here");
  });
});
