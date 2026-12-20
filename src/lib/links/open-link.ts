/**
 * Navigating to an opened `keeper://` link (KD/AD-8, story D1.3).
 *
 * The shell resolved the link through `link.resolve` as the person and handed the webview its
 * target; this only navigates. A `view` target the shell registry presents switches the primary
 * view; any other view does nothing but log. A view that arrives before the registry and the
 * capabilities are hydrated (a link that launched keeper) is held and applied once they are, so a
 * cold launch does not drop it. Every target is kept in {@link openedLinkStore}, so the view that
 * reads a focus (the journey, J2.4) finds the one opened last. Nothing here writes, presents or
 * decides (INV-10).
 */
import { createStore } from "zustand/vanilla";
import type { LinkTargetVm } from "@/lib/ipc/gen/LinkTargetVm";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { type PrimaryView, primaryViewStore } from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";

export interface OpenedLinkState {
  /** The target opened last, `null` until a link is opened. */
  latest: LinkTargetVm | null;
  /** How many targets were opened, so a reader can tell a repeat of the same link. */
  count: number;
  /** A view target waiting for the registry and the capabilities to hydrate. */
  held: LinkTargetVm | null;
  /** Keep `target` as the latest; a newer target replaces any held view. */
  keep: (target: LinkTargetVm) => void;
}

/** The opened links, created once at module load like the other UI stores. */
export const openedLinkStore = createStore<OpenedLinkState>()((set) => ({
  latest: null,
  count: 0,
  held: null,
  keep: (target) => set((state) => ({ latest: target, count: state.count + 1, held: null })),
}));

/** Whether the shell can say which views it presents: the registry and the capabilities are in. */
function hydrated(): boolean {
  return shellRegistryStore.getState().registry !== null && capabilitiesStore.getState().hydrated;
}

/** Show `target`'s view when the registry presents it; else log, naming nothing of the link. */
function show(target: LinkTargetVm): boolean {
  const views = presentViews(shellRegistryStore.getState().registry, capabilitiesStore.getState());
  const view = views.find((candidate) => candidate.id === target.view);
  if (view === undefined) {
    console.info("keeper: a link opened a view this keeper does not show");
    return false;
  }
  primaryViewStore.getState().setView(view.id as PrimaryView);
  return true;
}

/** Apply a held view once the stores have hydrated. */
function applyHeld(): void {
  const held = openedLinkStore.getState().held;
  if (held !== null && hydrated()) {
    openedLinkStore.setState({ held: null });
    show(held);
  }
}

let watching = false;

/** Follow the registry and the capabilities until a held view can be applied (once per module). */
function watchHydration(): void {
  if (watching) {
    return;
  }
  watching = true;
  shellRegistryStore.subscribe(applyHeld);
  capabilitiesStore.subscribe(applyHeld);
}

/**
 * Keep `target`, and for a view the registry presents now, show it; a view that arrives before the
 * registry and the capabilities are hydrated is held until they are. Answers whether the primary
 * view changed now.
 */
export function openLinkTarget(target: LinkTargetVm): boolean {
  openedLinkStore.getState().keep(target);
  if (target.kind !== "view" || target.view === undefined) {
    return false;
  }
  if (!hydrated()) {
    openedLinkStore.setState({ held: target });
    watchHydration();
    return false;
  }
  return show(target);
}
