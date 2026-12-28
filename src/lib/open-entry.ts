/**
 * The one way to a file or a folder of a drive that something names by its place there: a link, a
 * conflict, what a connection found, an item of the inbox, a page of the calendar, an agent's show
 * (all-in-river Epic 3, Story 3.1: E03-REQ-01, E03-REQ-02).
 *
 * On a healthy desktop River a file opens over the stone it lies on and a folder is gone to. The way
 * there is the entry's node, which the listing of its folder carries on every system; the command that
 * looks a node up by its entry answers on macOS alone. Files has it as before where there is no such
 * river, where the entry has no node or the map does not know it yet, and for whoever is in Files.
 *
 * As `open-setting.ts`: nothing is kept before the person has let go of the room and of the file they
 * are in, and nothing of a view is imported here.
 */
import { logFailure } from "@/lib/failure";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { nodeLink } from "@/lib/links/keeper-link";
import { canLandOnRiverNow, landOnRiverNodeNow, mapTurn } from "@/lib/places/requested-place";
import { type FilesTarget, showEntryInFiles } from "@/lib/stores/files-target";
import { hasViewDoor, primaryViewStore } from "@/lib/stores/primary-view";

/** Where an entry lies, and its node where it has one the map can stand on. */
export interface EntryPlace extends Omit<FilesTarget, "seq"> {
  node: string | null;
}

/** The node of `entry` that the map can go to: none of an archived or a merged one. */
export function standingNode(entry: Pick<ReadOnlyEntryVm, "node"> | undefined): string | null {
  const node = entry?.node;
  return node != null && node.lifecycle === "active" ? node.id : null;
}

let asked = 0;

/**
 * Tells whether the person is still where they are now, in the same view and on the same stone, and
 * has asked for nothing else. What is looked up takes its time, and moves nobody who went on.
 */
export function stillHere(): () => boolean {
  const mine = asked;
  const turn = mapTurn();
  const { view } = primaryViewStore.getState();
  return () => mine === asked && turn === mapTurn() && primaryViewStore.getState().view === view;
}

/** {@link stillHere} of what the person asks for now, which takes the place of what they asked before. */
export function asking(): () => boolean {
  asked += 1;
  return stillHere();
}

/**
 * Ask the river for `place`. `false`: it cannot, and nothing was asked. `shown` runs once the river
 * stands there, `inFiles` where the map turns out not to know the node; without it the map says so.
 * `may` is asked on the way, before anything moves.
 */
export function openOnItsStone(
  place: EntryPlace,
  inFiles: (() => void) | undefined,
  shown?: () => void,
  may?: () => boolean,
): boolean {
  if (place.node === null || primaryViewStore.getState().view === "files") return false;
  return landOnRiverNodeNow(nodeLink(place.domain, place.node), {
    open: may ?? true,
    onArrive: shown,
    onMissing: inFiles,
  });
}

/** Show `target` in Files, keeping what is being written; a room that stands asks for itself. */
export function openInFiles(target: Omit<FilesTarget, "seq">): void {
  if (hasViewDoor() && primaryViewStore.getState().view !== "files") showEntryInFiles(target);
  else leaveKeepingDrafts(() => showEntryInFiles(target));
}

/** `target` with its node, for which its folder is listed; without one where the river is not asked. */
export async function withNode(target: Omit<FilesTarget, "seq">): Promise<EntryPlace> {
  let node: string | null = null;
  if (primaryViewStore.getState().view !== "files" && canLandOnRiverNow()) {
    try {
      const { entries } = await filesReadonlyListAll(target.domain, target.drive, target.folder);
      node = standingNode(entries.find(({ id }) => id === target.entryId));
    } catch (raw: unknown) {
      logFailure("entry.listFolder")(raw);
    }
  }
  return { ...target, node };
}

/** Open the entry `target` names, unless another was asked for or the person went elsewhere meanwhile. */
export async function openEntry(target: Omit<FilesTarget, "seq">): Promise<void> {
  const still = asking();
  const place = await withNode(target);
  if (!still()) return;
  const inFiles = () => openInFiles(target);
  if (!openOnItsStone(place, inFiles)) inFiles();
}
