/**
 * Every view and section the registry declares is bound, and nothing is bound
 * that the registry does not declare (story 124.2-AC8).
 *
 * Read from the committed snapshot — the registry the real composition
 * answers (`keeper-cli`'s test writes it) — against the component map in
 * `src/lib/contributions/`. An unbound id would draw a one-line sentence in
 * place of a pane or a section; a binding with no id is dead code that
 * suggests a surface the app does not have.
 */
import { icons } from "lucide-react";
import { describe, expect, it } from "vitest";
import { FILES_SELECTION_ACTIONS, FILES_SELECTION_ACTIONS_SLOT } from "@/lib/contributions/files";
import { ICONS } from "@/lib/contributions/icons";
import { NODE_OPEN_SLOT, NODE_OPENERS } from "@/lib/contributions/node-open";
import { moduleOf, NODE_SLOTS } from "@/lib/contributions/nodes";
import {
  HOST_PANEL_KIND,
  PANEL_FILE_ACTIONS,
  PANEL_FILE_ACTIONS_SLOT,
  PANEL_KINDS,
} from "@/lib/contributions/panels";
import { SETTINGS_SECTIONS } from "@/lib/contributions/settings";
import { VIEW_PANEL_EMPTY_SENTENCES, VIEWS } from "@/lib/contributions/views";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { A2UI_HOSTED_SLOTS } from "@/lib/stores/a2ui-slots";
import SHELL_REGISTRY_SNAPSHOT from "../../catalogue/shell-registry.json";

const SNAPSHOT = SHELL_REGISTRY_SNAPSHOT as ShellRegistryVm;

/** The ids `declared` names that `bound` lacks, and the bound ones it does not name. */
function mismatch(declared: readonly string[], bound: readonly string[]) {
  return {
    unbound: declared.filter((id) => !bound.includes(id)),
    undeclared: bound.filter((id) => !declared.includes(id)),
  };
}

const NONE = { unbound: [], undeclared: [] };

describe("the component map binds exactly the registry (124.2-AC8)", () => {
  it("binds every view component, and no other", () => {
    const declared = SNAPSHOT.views.flatMap((view) =>
      view.component === null ? [] : [view.component],
    );
    expect(mismatch(declared, Object.keys(VIEWS))).toEqual(NONE);
  });

  it("names a view for every empty-panel sentence", () => {
    const declared = SNAPSHOT.views
      .filter((view) => view.documentArea !== "none")
      .map((view) => view.id);
    expect(mismatch(declared, Object.keys(VIEW_PANEL_EMPTY_SENTENCES)).undeclared).toEqual([]);
  });

  it("binds every view icon, each to the lucide glyph of that name, and no other", () => {
    const declared = SNAPSHOT.views.map((view) => view.icon);
    expect(mismatch(declared, Object.keys(ICONS))).toEqual(NONE);
    for (const [id, icon] of Object.entries(ICONS)) {
      const name = id.replace(/(^|-)([a-z0-9])/g, (_, __, letter: string) => letter.toUpperCase());
      expect(icon, id).toBe(icons[name as keyof typeof icons]);
    }
  });

  it("binds every settings section component, and no other", () => {
    const declared = SNAPSHOT.categories.flatMap((category) =>
      category.sections.map((section) => section.component),
    );
    expect(mismatch(declared, Object.keys(SETTINGS_SECTIONS))).toEqual(NONE);
  });

  it("binds every panel kind component, and no other; `file` is the strip's own (124.3-AC7)", () => {
    const declared = SNAPSHOT.panelKinds.flatMap((kind) =>
      kind.component === null ? [] : [kind.component],
    );
    expect(mismatch(declared, [HOST_PANEL_KIND, ...Object.keys(PANEL_KINDS)])).toEqual(NONE);
  });

  it("hosts every slot, and binds every fill of it, and no other (124.3-AC7)", () => {
    const hosted: Readonly<Record<string, Readonly<Record<string, unknown>>>> = {
      [PANEL_FILE_ACTIONS_SLOT]: PANEL_FILE_ACTIONS,
      [FILES_SELECTION_ACTIONS_SLOT]: FILES_SELECTION_ACTIONS,
      ...NODE_SLOTS,
      [NODE_OPEN_SLOT]: NODE_OPENERS,
      // The journey's agent slots host a2ui surfaces, never fills (RJ/AD-7).
      ...Object.fromEntries(A2UI_HOSTED_SLOTS.map((slot) => [slot, {}])),
    };
    expect(
      mismatch(
        SNAPSHOT.slots.map((slot) => slot.id),
        Object.keys(hosted),
      ),
    ).toEqual(NONE);
    for (const slot of SNAPSHOT.slots) {
      const declared = slot.fills.map((fill) => fill.component);
      expect(mismatch(declared, Object.keys(hosted[slot.id] ?? {})), slot.id).toEqual(NONE);
    }
  });

  it("gives a node four slots, hosted by the app, each fill named by module and place (E03-REQ-01)", () => {
    const node = SNAPSHOT.slots.filter(({ id }) => id.startsWith("node/"));
    expect(node.map(({ id }) => id).sort()).toEqual([
      "node/create/v1",
      "node/open/v1",
      "node/settings/v1",
      "node/view/v1",
    ]);
    for (const { id, module, fills } of node) {
      expect(module, id).toBe("app");
      for (const fill of fills)
        expect(id).toBe(`node/${fill.id.slice(moduleOf(fill.id).length + 1)}/v1`);
    }
  });

  it("fails on a declared id with no binding, and on a binding with no id", () => {
    expect(mismatch(["files", "new-view"], ["files", "old-view"])).toEqual({
      unbound: ["new-view"],
      undeclared: ["old-view"],
    });
  });
});
