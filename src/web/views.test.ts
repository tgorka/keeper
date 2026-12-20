/**
 * The web view table binds exactly the committed registry's `web: true` views (KD/AD-6), as
 * `src/test/contribution-bindings.test.ts` does for the desktop's views.
 */
import { describe, expect, it } from "vitest";
import type { ShellRegistryVm } from "@/lib/ipc/gen/ShellRegistryVm";
import SHELL_REGISTRY_SNAPSHOT from "../../catalogue/shell-registry.json";
import { WEB_VIEWS } from "./views";

const SNAPSHOT = SHELL_REGISTRY_SNAPSHOT as ShellRegistryVm;

/** The web views `registry` declares that `bound` lacks, and the bound ones it does not declare. */
function mismatch(registry: ShellRegistryVm, bound: readonly string[]) {
  const declared = registry.views.flatMap((view) =>
    view.web === true ? [view.component ?? `${view.id} (no component)`] : [],
  );
  return {
    unbound: declared.filter((id) => !bound.includes(id)),
    undeclared: bound.filter((id) => !declared.includes(id)),
  };
}

describe("the web view table binds exactly the registry's web views", () => {
  it("binds every web view of the committed registry, and no other", () => {
    // The graph module's River view (J2.2) is the first.
    expect(Object.keys(WEB_VIEWS)).toEqual(["journey"]);
    expect(mismatch(SNAPSHOT, Object.keys(WEB_VIEWS))).toEqual({ unbound: [], undeclared: [] });
  });

  it("fails on a web view with no binding, and on a binding no web view names", () => {
    const bound = Object.keys(WEB_VIEWS);
    const flipped: ShellRegistryVm = {
      ...SNAPSHOT,
      views: SNAPSHOT.views.map((view) => (view.id === "graph" ? { ...view, web: true } : view)),
    };
    expect(mismatch(flipped, bound)).toEqual({ unbound: ["graph"], undeclared: [] });
    expect(mismatch(SNAPSHOT, [...bound, "river"])).toEqual({ unbound: [], undeclared: ["river"] });
    const noComponent: ShellRegistryVm = {
      ...SNAPSHOT,
      views: SNAPSHOT.views.map((view) => (view.id === "inbox" ? { ...view, web: true } : view)),
    };
    expect(mismatch(noComponent, bound).unbound).toEqual(["inbox (no component)"]);
  });
});
