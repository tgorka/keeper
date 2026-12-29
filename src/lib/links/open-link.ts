/**
 * Navigating to an opened `keeper://` link (KD/AD-8, story D1.3).
 *
 * The shell resolved the link through `link.resolve` as the person and handed the webview its
 * target; this only navigates. A `view` target the shell registry presents switches the primary
 * view; any other view does nothing but log. A view that arrives before the registry, the
 * capabilities and this device's home are in (a link that launched keeper) is held and applied once
 * they are, so a cold launch does not drop it. Every target is kept in {@link openedLinkStore}, so
 * the view that reads a focus (the journey, J2.4) finds the one opened last. Nothing here writes, presents or
 * decides (INV-10).
 *
 * {@link openKeeperLink} is the way in for a link a person presses inside keeper: it resolves the
 * link itself, and opens a drive's file over its stone. A `path` link the OS opened still changes no view.
 */
import { createStore } from "zustand/vanilla";
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import { filesReadonlyRoots } from "@/lib/ipc/client";
import type { LinkTargetVm } from "@/lib/ipc/gen/LinkTargetVm";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { setLinkOpener } from "@/lib/links/link-opener";
import { asking, type EntryPlace, openInFiles, openOnItsStone, placeOnMap } from "@/lib/open-entry";
import { openCompanionConversations } from "@/lib/places/requested-place";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { hiddenViews, homeStore } from "@/lib/stores/home";
import {
  hasViewDoor,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
  viewAsked,
} from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";

export interface OpenedLinkState {
  /** The target opened last, `null` until a link is opened. */
  latest: LinkTargetVm | null;
  /** How many targets were opened, so a reader can tell a repeat of the same link. */
  count: number;
  /** A view target waiting for the registry, the capabilities and the home. */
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

/** Whether the shell can say which views it presents: the registry, the capabilities, the home. */
function hydrated(): boolean {
  return (
    shellRegistryStore.getState().registry !== null &&
    capabilitiesStore.getState().hydrated &&
    homeStore.getState().settled
  );
}

/** The present, not hidden view with this id. */
function presentView(id: string | undefined) {
  return presentViews(
    shellRegistryStore.getState().registry,
    capabilitiesStore.getState(),
    hiddenViews(),
  ).find((candidate) => candidate.id === id);
}

/** Show `target`'s view when the registry presents it; else log, naming nothing of the link. */
function show(target: LinkTargetVm): boolean {
  if (target.view === "sessions") {
    return openCompanionConversations();
  }
  // Where Graph's commands are not linked (Linux), keeper://view/graph lands on the River map.
  // Where Graph IS linked (macOS) but hidden in this device's home, refuse like any hidden view.
  const view =
    presentView(target.view) ??
    (target.view === "graph" && !capabilitiesStore.getState().capabilities.graphView
      ? presentView(RIVER_VIEW)
      : undefined);
  if (view === undefined) {
    console.info("keeper: a link opened a view this keeper does not show");
    return false;
  }
  // Any program can open a link, so the one a person is writing in must lose nothing by it.
  // When a standing room holds `viewDoor`, `Ground` wraps the actual commit in `leaveKeepingDrafts`
  // once `beforeLeave` approves — calling it outside `setView` would blur the active editor before
  // the user even answers the unsaved-work prompt.
  if (primaryViewStore.getState().view === view.id) {
    viewAsked();
  } else if (hasViewDoor()) {
    primaryViewStore.getState().setView(view.id as PrimaryView);
  } else {
    leaveKeepingDrafts(() => primaryViewStore.getState().setView(view.id as PrimaryView));
  }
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

/** Follow the three until a held view can be applied (once per module). */
function watchHydration(): void {
  if (watching) {
    return;
  }
  watching = true;
  shellRegistryStore.subscribe(applyHeld);
  capabilitiesStore.subscribe(applyHeld);
  homeStore.subscribe(applyHeld);
}

/**
 * Keep `target`, and for a view the registry presents now, show it; a view that arrives before the
 * registry, the capabilities and the home are in is held until they are. Answers whether the primary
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

/**
 * Where `path` lies in one of `domain`'s own drives, as that drive's listing names it; `null` when
 * none holds it. Another domain's drive is never listed. A drive that cannot list the folder is
 * logged and passed over.
 */
export async function findInDrives(domain: string, path: string): Promise<EntryPlace | null> {
  const folder = path.slice(0, Math.max(path.lastIndexOf("/"), 0));
  for (const root of await filesReadonlyRoots()) {
    if (root.domain !== domain) {
      continue;
    }
    try {
      const listing = await filesReadonlyListAll(domain, root.drive, folder);
      const entry = listing.entries.find((candidate) => candidate.path === path);
      if (entry !== undefined) {
        return {
          domain,
          drive: root.drive,
          folder: listing.path,
          entryId: entry.id,
          ...placeOnMap(entry, listing),
        };
      }
    } catch (raw: unknown) {
      logFailure("link.listFolder")(raw);
    }
  }
  return null;
}

/**
 * Open a `keeper://` link pressed inside keeper: resolve it as the person, open a `path` target over
 * its stone on the river (or in Files, `open-entry.ts`), and hand any other target to
 * {@link openLinkTarget}. Answers whether it opened; a refused link, a path no drive of its domain
 * holds, or a person who went elsewhere meanwhile changes no view.
 */
export async function openKeeperLink(link: string): Promise<boolean> {
  const still = asking();
  try {
    const target = await coreClient().call("link.resolve", { link });
    if (target.kind !== "path") {
      return openLinkTarget(target);
    }
    if (target.domain === undefined || target.path === undefined) {
      return false;
    }
    const place = await findInDrives(target.domain, target.path);
    if (place === null || !still()) {
      return false;
    }
    const { node: _node, bare: _bare, ...inDrive } = place;
    const inFiles = () => openInFiles({ ...inDrive, open: true });
    const files = presentView("files") !== undefined;
    if (openOnItsStone(place, files ? inFiles : undefined)) return true;
    if (!files) return false;
    inFiles();
    return true;
  } catch (raw: unknown) {
    logFailure("link.open")(raw);
    return false;
  }
}

// Surfaces that other windows have too ask for it there.
setLinkOpener(openKeeperLink);
