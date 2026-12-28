/**
 * The shell registry mirror (story 124.2, MA/AD-9).
 *
 * What the modules this binary composes add to the interface — views, settings
 * categories and their sections — as Rust's `shell_registry` command answered
 * it (124.1). `App` fetches it once per document, beside session restore and
 * the capability handshake, and mounts the shell only once it is here: the
 * first frame is today's first frame, never a shell drawn from a default that
 * the answer then replaces (two copies that drift).
 *
 * The registry carries each contribution's condition, not its verdict. The
 * conditions are evaluated here, on every render, against the live
 * {@link CapabilitiesState} mirror, so a capability that changes while keeper
 * runs (98.2's `sessions` on a phone) changes the shell without a refetch. A
 * contribution whose condition fails is absent — no row, section, greyed
 * control or gap (AD-27).
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import type { Condition } from "@/lib/ipc/gen/Condition";
import type { RegistryCategoryVm } from "@/lib/ipc/gen/RegistryCategoryVm";
import type { RegistryFillVm } from "@/lib/ipc/gen/RegistryFillVm";
import type { RegistryPanelKindVm } from "@/lib/ipc/gen/RegistryPanelKindVm";
import type { RegistrySectionVm } from "@/lib/ipc/gen/RegistrySectionVm";
import type { RegistryViewVm } from "@/lib/ipc/gen/RegistryViewVm";
import { type CapabilitiesState, isReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { RIVER_VIEW } from "@/lib/stores/primary-view";

export interface ShellRegistryState {
  /** The registry as Rust served it; `null` until it has answered. */
  registry: ShellRegistryVm | null;
  /** Whether the one fetch failed: the shell is then never drawn (R381). */
  failed: boolean;
  /**
   * The River has stood in it since this page came up. The first answer has none, for it comes before the drives are bound: one that is
   * missing is still to come, until it was there once and went.
   */
  hadRiver: boolean;
  /** Mirror the served registry. */
  applyRegistry: (vm: ShellRegistryVm) => void;
  /** Record that the fetch failed. */
  failRegistry: () => void;
}

/** The vanilla store, created once at module load like the capabilities mirror. */
export const shellRegistryStore = createStore<ShellRegistryState>()((set) => ({
  registry: null,
  failed: false,
  hadRiver: false,
  applyRegistry: (vm) =>
    set(({ hadRiver }) => ({
      registry: vm,
      failed: false,
      hadRiver: hadRiver || vm.views.some(({ id }) => id === RIVER_VIEW),
    })),
  failRegistry: () => set({ failed: true }),
}));

/** React selector hook over {@link shellRegistryStore}. */
export function useShellRegistry<T>(selector: (state: ShellRegistryState) => T): T {
  return useStore(shellRegistryStore, selector);
}

/**
 * Whether a contribution may exist now: its capability flag, when it names
 * one, is on, and its tier, when it names the desktop, is not the reduced one
 * (`isReducedCapabilityPlatform`, AD-189). No condition: always present.
 */
export function conditionHolds(condition: Condition, capabilities: CapabilitiesState): boolean {
  if (condition.capability !== null && !capabilities.capabilities[condition.capability]) {
    return false;
  }
  return condition.tier === null || !isReducedCapabilityPlatform(capabilities);
}

/**
 * The views whose condition holds and which are not among `hidden`
 * (`HomeVm.hiddenViews`, `home.ts`), in host order. `hidden` is required, so
 * that no reader draws a view this device's home leaves out.
 */
export function presentViews(
  registry: ShellRegistryVm | null,
  capabilities: CapabilitiesState,
  hidden: readonly string[],
): RegistryViewVm[] {
  return (registry?.views ?? []).filter(
    (view) => !hidden.includes(view.id) && conditionHolds(view.condition, capabilities),
  );
}

/**
 * Where the companion stands among `views`: right after the River, else before Settings. It is the
 * shell's own and in no registry (D-120), so the menu and the list of all places ask here.
 */
export function companionAt(views: readonly { readonly id: string }[]): number {
  const river = views.findIndex(({ id }) => id === RIVER_VIEW);
  if (river >= 0) return river + 1;
  const settings = views.findIndex(({ id }) => id === "settings");
  return settings >= 0 ? settings : views.length;
}

/**
 * Every settings category in host order, each keeping only the sections whose
 * condition holds. A category may be left with none; the Settings body draws
 * only those with at least one.
 */
export function settingsCategories(
  registry: ShellRegistryVm | null,
  capabilities: CapabilitiesState,
): RegistryCategoryVm[] {
  return (registry?.categories ?? []).map((category) => ({
    ...category,
    sections: category.sections.filter((section) =>
      conditionHolds(section.condition, capabilities),
    ),
  }));
}

/** The settings sections whose condition holds, in host order across categories. */
export function presentSections(
  registry: ShellRegistryVm | null,
  capabilities: CapabilitiesState,
): RegistrySectionVm[] {
  return settingsCategories(registry, capabilities).flatMap((category) => category.sections);
}

/**
 * The fills of one slot whose condition holds, in the order Rust composed:
 * the host's `SlotDecl` list first, the fills it does not name after them, by
 * id (story 124.3). None for a slot the registry does not declare.
 */
export function presentFills(
  registry: ShellRegistryVm | null,
  capabilities: CapabilitiesState,
  slotId: string,
): RegistryFillVm[] {
  const slot = registry?.slots.find((candidate) => candidate.id === slotId);
  return (slot?.fills ?? []).filter((fill) => conditionHolds(fill.condition, capabilities));
}

/** The declared panel kind `kind`, or `undefined` for one the registry does not declare. */
export function panelKindOf(
  registry: ShellRegistryVm | null,
  kind: string,
): RegistryPanelKindVm | undefined {
  return registry?.panelKinds.find((candidate) => candidate.id === kind);
}
