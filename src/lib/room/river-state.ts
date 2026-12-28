/**
 * The shell's three states for the River ground (all-in-river AR/AD-5, E01-REQ-11).
 *
 * - `"not-yet"`: the shell registry has not answered yet, or has no River so far. The shell is drawn
 *   from the first answer, which comes before this device's drives are bound, and the River joins it
 *   with them (`shell-registry-follow.ts`): only its absence says nothing.
 * - `"not-here"`: the River is hidden by this device's home, gated off by capabilities, failed to
 *   load/render, was there and went, or no drive can come that it would be the map of.
 * - `"there"`: the River is present and healthy; desktop views in `ROOMS` stand in rooms over it.
 *
 * When the state is `"not-yet"` or `"not-here"`, views open directly without `<Ground>`. Whether the side
 * menu stands beside them then is `sideMenuShows` (`@/lib/stores/side-menu`).
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { linuxChords } from "@/lib/chord";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { type AccountState, accountStore, useAccountStore } from "@/lib/stores/account";
import {
  type CapabilitiesState,
  capabilitiesStore,
  useCapabilitiesStore,
} from "@/lib/stores/capabilities";
import { hiddenViews, useHiddenViews } from "@/lib/stores/hidden-views";
import { type HqHolderState, hqHolderStore } from "@/lib/stores/hq-holder";
import { usePlatformStore } from "@/lib/stores/platform";
import { RIVER_VIEW } from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore, useShellRegistry } from "@/lib/stores/shell-registry";

export type RiverState = "there" | "not-yet" | "not-here";

export interface RiverStateInput {
  registry: ShellRegistryVm | null;
  capabilities: CapabilitiesState;
  hiddenViews: readonly string[];
  failed: boolean;
  /** One that is not in the registry may still join it. */
  mayCome: boolean;
}

/**
 * No drive can come to this device: it has no keeper account and holds nobody's drives. Both are asked of what Rust has told this page
 * by itself; `false` until it has.
 */
const noDriveComes = (
  { vm, mirrorStatus }: Pick<AccountState, "vm" | "mirrorStatus">,
  { holder }: Pick<HqHolderState, "holder">,
): boolean => mirrorStatus === "ready" && !vm.configured && holder?.kind === "nobody";

export interface RiverFailureState {
  /** Whether the River map failed to load or threw on this visit. */
  failed: boolean;
  /** Mirror `Ground`'s map-failure state into the shell. */
  setFailed: (failed: boolean) => void;
}

/** Vanilla store mirroring whether the River map has failed, shared by `Ground` and `AppShell`. */
export const riverFailureStore = createStore<RiverFailureState>()((set) => ({
  failed: false,
  setFailed: (failed) => set((state) => (state.failed === failed ? state : { failed })),
}));

/**
 * Whether a view stands out of sight under something of the map's, the list of places or the unfolded search: a chord that acts inside
 * that view would act on what nobody sees.
 */
export const viewIsUnderMap = (): boolean =>
  document.querySelector(".room[data-hidden], [data-whole][data-hidden]") !== null;

export interface RiverGroundState {
  /** Whether `<Ground>` (hosting the mounted River map and any room over it) is currently mounted. */
  mounted: boolean;
  setMounted: (mounted: boolean) => void;
  /** Unfolds the River's search from wherever the person is; `null` while no map stands that has one. */
  search: (() => void) | null;
  /** Gives the focus to what the person is in: the view over the map, else what stands in the river. `null` while neither does. */
  focus: (() => void) | null;
  /** A view of `ROOMS` is drawn without its room, which failed: no bar with `Places` stands over it. */
  roomless: boolean;
}

/**
 * Tracks whether `<Ground>` is actively mounted in the desktop shell.
 *
 * Non-room views (`keeperbook`), narrowed `<768px` PhoneShell layouts, and map/room error fallbacks
 * unmount `<Ground>` even while `riverState === "there"`. The companion's own view stands over it.
 * When `<Ground>` is not mounted, `river-view.tsx`'s flag listener is not installed, so Linux
 * `Alt+1..5` must stay live as view shortcuts rather than becoming dead keys.
 */
export const riverGroundStore = createStore<RiverGroundState>()((set) => ({
  mounted: false,
  search: null,
  focus: null,
  roomless: false,
  setMounted: (mounted) => set((state) => (state.mounted === mounted ? state : { mounted })),
}));

/**
 * Unfold the River's search (all-in-river E04-REQ-06), and say whether it did: a healthy River stands under
 * whatever the person is in. `false` in keeper's other views and where the River is not here.
 */
export function openRiverSearch(): boolean {
  const { search } = riverGroundStore.getState();
  if (search === null || currentRiverState() !== "there") return false;
  search();
  return true;
}

/** Pure derivation of the shell's River state from registry, capabilities, home and failure. */
export function deriveRiverState({
  registry,
  capabilities,
  hiddenViews,
  failed,
  mayCome,
}: RiverStateInput): RiverState {
  if (registry === null) {
    return "not-yet";
  }
  if (failed || hiddenViews.includes(RIVER_VIEW)) {
    return "not-here";
  }
  if (mayCome && !registry.views.some(({ id }) => id === RIVER_VIEW)) {
    return "not-yet";
  }
  const present = presentViews(registry, capabilities, hiddenViews);
  return present.some((entry) => entry.id === RIVER_VIEW) ? "there" : "not-here";
}

/** Live River state for the desktop shell and side-menu visibility override. */
export function useRiverState(): RiverState {
  const registry = useShellRegistry((s) => s.registry);
  const capabilities = useCapabilitiesStore((s) => s);
  const hiddenViews = useHiddenViews();
  const failed = useStore(riverFailureStore, (s) => s.failed);
  const hadRiver = useShellRegistry((s) => s.hadRiver);
  const holder = useStore(hqHolderStore, (s) => s.holder);
  const none = useAccountStore((account) => noDriveComes(account, { holder }));
  return deriveRiverState({
    registry,
    capabilities,
    hiddenViews,
    failed,
    mayCome: !hadRiver && !none,
  });
}

/** Synchronous River state for non-React callers (shortcuts, global summon, home fallback). */
export function currentRiverState(): RiverState {
  const { registry, hadRiver } = shellRegistryStore.getState();
  return deriveRiverState({
    registry,
    mayCome: !hadRiver && !noDriveComes(accountStore.getState(), hqHolderStore.getState()),
    capabilities: capabilitiesStore.getState(),
    hiddenViews: hiddenViews(),
    failed: riverFailureStore.getState().failed,
  });
}

/**
 * Whether `Alt+1..5` belong to the River's flags rather than keeper's view chords 1..5
 * (AR/AD-9, E01-REQ-07). True on Linux while `<Ground>` is mounted and the River ground
 * is active (`"there"`). Non-room views (`keeperbook`) and
 * narrowed PhoneShell unmount `<Ground>`, keeping `Alt+1..5` live there. macOS binds
 * `⌘1..5` for views and `Alt+1..5` for flags, so there is no collision there.
 */
export function riverFlagsOwnNumberChords(): boolean {
  return linuxChords() && riverGroundStore.getState().mounted && currentRiverState() === "there";
}

/** Reactive twin of {@link riverFlagsOwnNumberChords} for palette and cheat-sheet rows. */
export function useRiverFlagsOwnNumberChords(): boolean {
  const linux = usePlatformStore((s) => s.desktop?.chord === "linux");
  const groundMounted = useStore(riverGroundStore, (s) => s.mounted);
  const riverState = useRiverState();
  return linux && groundMounted && riverState === "there";
}

/**
 * Navigation action ids whose `1..5` view chords collide with the River's `Alt+1..5`
 * flag chords on Linux (AR/AD-9, E01-REQ-07). While the River flags own those chords,
 * the palette and cheat sheet withhold their shortcut badge so they never promise a
 * chord that jumps to a flag instead.
 */
const RIVER_FLAG_NUMBER_ACTIONS = new Set([
  "open-inbox",
  "open-archive",
  "open-approval",
  "open-bridges",
  "open-recording",
]);

/** The shortcut chip to display for `actionId`, withholding `Alt+1..5` while River flags own them. */
export function shownActionShortcut(
  actionId: string,
  shortcut: string | null,
  flagsOwnChords: boolean,
): string | null {
  if (shortcut === null) {
    return null;
  }
  if (flagsOwnChords && RIVER_FLAG_NUMBER_ACTIONS.has(actionId)) {
    return null;
  }
  return shortcut;
}
