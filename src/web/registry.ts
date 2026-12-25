/**
 * What the keeper web extension's page shows of keeper's registry (KD/AD-6, MA/AD-9: one registry,
 * two renderers). The page bundles `catalogue/shell-registry.json`, the registry the shell's
 * `shell_registry` builds, and intersects it with the live `app.modules`, so a view whose module
 * this keeper lacks or failed is not listed. No catalogue operation is added for it.
 *
 * The bundled registry is this build's own, not keeper's: no operation reaches the registry over
 * the Web door. A keeper of another version or catalogue is detected (`app.version`'s version and
 * catalogue digest against the page's, and the page says so), but a registry that drifted within one
 * version and one catalogue is not detectable without an operation. Whatever the registry says, a
 * listed view still needs its module `ready` in keeper's own `app.modules`.
 */
import type { ModulesVm, VersionVm } from "@/lib/core/gen/operations";
import type { RegistryViewVm } from "@/lib/ipc/gen/RegistryViewVm";
import type { ShellRegistryVm } from "@/lib/ipc/gen/ShellRegistryVm";

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** `app.modules`' answer when it has the shape the page reads, else `null`. */
export function parseModules(raw: unknown): ModulesVm | null {
  if (!isObject(raw) || !Array.isArray(raw.modules)) {
    return null;
  }
  const modules: ModulesVm["modules"] = [];
  for (const module of raw.modules) {
    if (!isObject(module) || typeof module.id !== "string" || typeof module.state !== "string") {
      return null;
    }
    modules.push({ id: module.id, state: module.state as ModulesVm["modules"][number]["state"] });
  }
  return { modules };
}

/** `app.version`'s answer when it has the shape the page reads, else `null`. */
export function parseVersion(raw: unknown): VersionVm | null {
  if (
    !isObject(raw) ||
    typeof raw.version !== "string" ||
    typeof raw.snapshot_digest !== "string" ||
    typeof raw.build !== "string"
  ) {
    return null;
  }
  let moduleDigests: Record<string, string> | undefined;
  if (raw.module_digests !== undefined) {
    if (!isObject(raw.module_digests)) {
      return null;
    }
    moduleDigests = {};
    for (const [module, digest] of Object.entries(raw.module_digests)) {
      if (typeof digest !== "string") {
        return null;
      }
      moduleDigests[module] = digest;
    }
  }
  return moduleDigests === undefined
    ? { version: raw.version, snapshot_digest: raw.snapshot_digest, build: raw.build }
    : {
        version: raw.version,
        snapshot_digest: raw.snapshot_digest,
        build: raw.build,
        module_digests: moduleDigests,
      };
}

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
