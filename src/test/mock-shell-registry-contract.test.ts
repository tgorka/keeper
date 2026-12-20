/**
 * The dev harness answers `shell_registry` with the committed snapshot
 * (story 124.1-AC6): `catalogue/shell-registry.json`, which `keeper-cli`'s
 * test writes from the modules it composes and the shell's own test holds
 * its answer to. A rig answer that drifted from it would show a registry no
 * binary has.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import type { ShellRegistryVm } from "@/lib/ipc/gen/ShellRegistryVm";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { MOCK_SHELL_REGISTRY } from "../../dev/mock-shell";

const COMMITTED: unknown = JSON.parse(
  readFileSync(resolve(import.meta.dirname, "../../catalogue/shell-registry.json"), "utf8"),
);

describe("the mock shell's shell_registry (124.1-AC6)", () => {
  it("is the committed registry snapshot", () => {
    expect(MOCK_SHELL_REGISTRY).toEqual(COMMITTED);
  });
});

describe("a view's web flag (E01-REQ-19, KD/AD-6)", () => {
  it("reaches the frontend's registry store with every view, true only for the River view", () => {
    const registry = COMMITTED as ShellRegistryVm;
    expect(registry.views.length).toBeGreaterThan(0);
    shellRegistryStore.getState().applyRegistry(registry);
    const views = shellRegistryStore.getState().registry?.views ?? [];
    expect(views.map((view) => view.web)).toEqual(
      registry.views.map((view) => view.id === "journey"),
    );
  });
});

describe("the River view (E02-REQ-48)", () => {
  it("is the graph module's own view, after Graph, with the Graph view unchanged", () => {
    const registry = COMMITTED as ShellRegistryVm;
    const ids = registry.views.map((view) => view.id);
    expect(ids[ids.indexOf("graph") + 1]).toBe("journey");
    const journey = registry.views.find((view) => view.id === "journey");
    expect(journey).toMatchObject({
      module: "graph",
      title: "River",
      icon: "waves-horizontal",
      component: "journey",
      documentArea: "none",
      web: true,
    });
    expect(registry.views.find((view) => view.id === "graph")).toMatchObject({
      module: "app",
      title: "Graph",
      icon: "waypoints",
      component: "graph",
      web: false,
    });
  });
});
