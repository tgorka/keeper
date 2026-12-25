import { describe, expect, it } from "vitest";
import type { ModulesVm } from "@/lib/core/gen/operations";
import type { RegistryViewVm } from "@/lib/ipc/gen/RegistryViewVm";
import type { ShellRegistryVm } from "@/lib/ipc/gen/ShellRegistryVm";
import SHELL_REGISTRY_SNAPSHOT from "../../catalogue/shell-registry.json";
import { parseModules, parseVersion, showsAgentPanels, webViews } from "./registry";
import { WEB_VIEWS } from "./views";

function view(id: string, module: string, web: boolean, component: string | null = id) {
  return {
    id,
    module,
    title: id,
    icon: "square",
    component,
    documentArea: "none",
    condition: { capability: null, tier: null },
    web,
  } satisfies RegistryViewVm;
}

function registry(views: RegistryViewVm[], panelKinds: string[] = []): ShellRegistryVm {
  return {
    views,
    categories: [],
    panelKinds: panelKinds.map((id) => ({ id, module: id, fallbackName: null, component: id })),
    slots: [],
    commands: [],
  };
}

const MODULES: ModulesVm = {
  modules: [
    { id: "graph", state: "ready" },
    { id: "files", state: "failed" },
  ],
};

describe("webViews", () => {
  it("lists only web views whose module is ready and whose component is bound, in order", () => {
    const listed = webViews(
      registry([
        view("journey", "graph", true),
        view("notes", "graph", false),
        view("drive", "absent", true),
        view("files", "files", true),
        view("unbound", "graph", true),
        view("chats", "graph", true, null),
        view("river", "graph", true),
      ]),
      MODULES,
      { journey: () => null, notes: () => null, drive: () => null, files: () => null, river: 1 },
    );
    expect(listed.map((v) => v.id)).toEqual(["journey", "river"]);
  });

  it("lists nothing before keeper names its modules", () => {
    expect(
      webViews(registry([view("journey", "graph", true)]), { modules: [] }, { journey: 1 }),
    ).toEqual([]);
  });

  it("lists the committed registry's River, and only it, while the graph module is ready", () => {
    const snapshot = SHELL_REGISTRY_SNAPSHOT as ShellRegistryVm;
    const all: ModulesVm = {
      modules: [...new Set(snapshot.views.map((v) => v.module))].map((id) => ({
        id,
        state: "ready",
      })),
    };
    expect(webViews(snapshot, all, WEB_VIEWS).map((v) => [v.id, v.title])).toEqual([
      ["journey", "River"],
    ]);
    const noGraph: ModulesVm = { modules: all.modules.filter((m) => m.id !== "graph") };
    expect(webViews(snapshot, noGraph, WEB_VIEWS)).toEqual([]);
  });
});

describe("showsAgentPanels", () => {
  it("is true when keeper has the a2ui panel kind", () => {
    expect(showsAgentPanels(registry([], ["note", "a2ui"]))).toBe(true);
    expect(showsAgentPanels(registry([], ["note"]))).toBe(false);
    expect(showsAgentPanels(SHELL_REGISTRY_SNAPSHOT as ShellRegistryVm)).toBe(true);
  });
});

describe("parseModules and parseVersion", () => {
  it("read the answers' shapes and refuse any other", () => {
    expect(parseModules(MODULES)).toEqual(MODULES);
    expect(parseModules({ modules: [] })).toEqual({ modules: [] });
    for (const bad of [
      null,
      [],
      { modules: null },
      { modules: {} },
      { modules: [null] },
      { modules: [{ id: 1, state: "ready" }] },
      { modules: [{ id: "graph" }] },
    ]) {
      expect(parseModules(bad), JSON.stringify(bad)).toBeNull();
    }
    const version = { version: "0.13.1", build: "b", snapshot_digest: "d" };
    expect(parseVersion(version)).toEqual(version);
    const withModules = { ...version, module_digests: { app: "aa", graph: "gg" } };
    expect(parseVersion(withModules)).toEqual(withModules);
    expect(parseVersion({ ...version, module_digests: "bad" })).toBeNull();
    expect(parseVersion({ ...version, module_digests: { app: 42 } })).toBeNull();
    expect(parseVersion({ ...version, version: { text: "x" } })).toBeNull();
    expect(parseVersion({ version: "0.13.1" })).toBeNull();
    expect(parseVersion("0.13.1")).toBeNull();
  });
});
