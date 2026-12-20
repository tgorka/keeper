/**
 * What the keeper web extension's page shows of keeper's registry (KD/AD-6, MA/AD-9: one registry,
 * two renderers). The page bundles `catalogue/shell-registry.json`, the registry the shell's
 * `shell_registry` builds, and intersects it with the live `app.modules`, so a view whose module
 * this keeper lacks or failed is not listed. No catalogue operation is added for it.
 */
import type { ModulesVm } from "@/lib/core/gen/operations";
import type { RegistryViewVm } from "@/lib/ipc/gen/RegistryViewVm";
import type { ShellRegistryVm } from "@/lib/ipc/gen/ShellRegistryVm";

/** The panel kind of agent surfaces, which only keeper's window draws (A2UI/AD-13, INV-5). */
export const AGENT_PANEL_KIND = "a2ui";

/**
 * The views the page lists, in registry order: those that declare `web: true`, whose module
 * `modules` says is `ready`, and whose component `bound` names.
 */
export function webViews(
  registry: ShellRegistryVm,
  modules: ModulesVm,
  bound: Readonly<Record<string, unknown>>,
): RegistryViewVm[] {
  const ready = new Set(
    modules.modules.filter((module) => module.state === "ready").map((module) => module.id),
  );
  const components = new Set(Object.keys(bound));
  return registry.views.filter(
    (view) =>
      view.web === true &&
      ready.has(view.module) &&
      view.component !== null &&
      components.has(view.component),
  );
}

/** Whether keeper has agent panels, which the page names but never draws. */
export function showsAgentPanels(registry: ShellRegistryVm): boolean {
  return registry.panelKinds.some((kind) => kind.id === AGENT_PANEL_KIND);
}
