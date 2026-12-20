/**
 * Navigating to an opened link's target (E01-REQ-13): a view the registry presents is shown; any
 * other target changes no view; every target is kept for the view that reads it (J2.4).
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { openedLinkStore, openLinkTarget } from "./open-link";

describe("openLinkTarget", () => {
  beforeEach(() => {
    primaryViewStore.setState({ view: "inbox" });
    openedLinkStore.setState({ latest: null, count: 0, held: null });
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
  });

  it("shows a view the registry presents and keeps the target", () => {
    const target = {
      kind: "view" as const,
      view: "graph",
      focus: { kind: "node" as const, server: "https://hq.example", domain: "tgdrive", node: "x" },
    };
    expect(openLinkTarget(target)).toBe(true);
    expect(primaryViewStore.getState().view).toBe("graph");
    expect(openedLinkStore.getState()).toMatchObject({ latest: target, count: 1 });
  });

  it("only logs a view the registry does not present", () => {
    const info = vi.spyOn(console, "info").mockImplementation(() => {});
    // An id no module contributes (the River view, `journey`, is presented since journey E02 S2).
    expect(openLinkTarget({ kind: "view", view: "atlas" })).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(info).toHaveBeenCalledTimes(1);
    expect(String(info.mock.calls[0]?.[0])).not.toContain("atlas");
    expect(openedLinkStore.getState().latest).toEqual({ kind: "view", view: "atlas" });
    info.mockRestore();
  });

  it("keeps a resource target without changing the view", () => {
    const target = {
      kind: "node" as const,
      server: "https://hq.example",
      domain: "tgdrive",
      node: "01JF0000000000000000000008",
    };
    expect(openLinkTarget(target)).toBe(false);
    expect(openLinkTarget(target)).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(openedLinkStore.getState()).toMatchObject({ latest: target, count: 2 });
  });

  it("holds a view that arrives before the registry, and shows it once the registry hydrates", () => {
    const registry = shellRegistryStore.getState().registry;
    shellRegistryStore.setState({ registry: null });
    try {
      expect(openLinkTarget({ kind: "view", view: "graph" })).toBe(false);
      expect(primaryViewStore.getState().view).toBe("inbox");
      expect(openedLinkStore.getState().held).toEqual({ kind: "view", view: "graph" });
      shellRegistryStore.setState({ registry });
      expect(primaryViewStore.getState().view).toBe("graph");
      expect(openedLinkStore.getState().held).toBeNull();
    } finally {
      shellRegistryStore.setState({ registry });
    }
  });

  it("holds a view until the capabilities hydrate too", () => {
    capabilitiesStore.setState({ hydrated: false });
    expect(openLinkTarget({ kind: "view", view: "settings" })).toBe(false);
    expect(primaryViewStore.getState().view).toBe("inbox");
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
    expect(primaryViewStore.getState().view).toBe("settings");
  });

  it("drops a held view when a newer target arrives", () => {
    const registry = shellRegistryStore.getState().registry;
    shellRegistryStore.setState({ registry: null });
    try {
      openLinkTarget({ kind: "view", view: "graph" });
      openLinkTarget({ kind: "node", server: "s", domain: "tgdrive", node: "x" });
      shellRegistryStore.setState({ registry });
      expect(primaryViewStore.getState().view).toBe("inbox");
    } finally {
      shellRegistryStore.setState({ registry });
    }
  });
});
