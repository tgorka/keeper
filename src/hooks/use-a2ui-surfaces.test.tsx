import { renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useA2uiSurfaces } from "@/hooks/use-a2ui-surfaces";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { resetA2uiAppForTest } from "@/lib/stores/a2ui-app";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { shellRegistryStore } from "@/lib/stores/shell-registry";

afterEach(() => {
  resetA2uiAppForTest();
});

function withRegistry(registry: ShellRegistryVm | null) {
  shellRegistryStore.setState({ registry, failed: false });
}

describe("useA2uiSurfaces (E03-REQ-05, D10)", () => {
  it("starts the mirror once when the registry lists the a2ui kind", () => {
    const fake = createMemoryA2uiTransport();
    const subscribe = vi.spyOn(fake.transport, "subscribe");
    resetA2uiAppForTest(fake.transport);
    // The committed desktop registry (the test setup's) lists it.
    const first = renderHook(() => useA2uiSurfaces());
    const second = renderHook(() => useA2uiSurfaces());
    first.rerender();
    second.unmount();
    expect(subscribe).toHaveBeenCalledTimes(1);
  });

  it("starts nothing where the registry has no a2ui kind, or has not answered", () => {
    const fake = createMemoryA2uiTransport();
    const subscribe = vi.spyOn(fake.transport, "subscribe");
    resetA2uiAppForTest(fake.transport);
    const registry = shellRegistryStore.getState().registry;
    if (registry === null) {
      throw new Error("the test setup installs the committed registry");
    }
    withRegistry(null);
    renderHook(() => useA2uiSurfaces());
    withRegistry({
      ...registry,
      panelKinds: registry.panelKinds.filter((kind) => kind.id !== "a2ui"),
    });
    renderHook(() => useA2uiSurfaces());
    expect(subscribe).not.toHaveBeenCalled();
  });
});
