/**
 * The one way to a file or a folder of a drive that something names by its place there: a link, a
 * conflict, what a connection found, an item of the inbox, a page of the calendar, an agent's show
 * (all-in-river Epic 3, Story 3.1: E03-REQ-01, E03-REQ-02).
 *
 * On a healthy desktop River a file opens over the stone it lies on and a folder is gone to. The way
 * there is the entry's node, which the listing of its folder carries on every system; the command that
 * looks a node up by its entry answers on macOS alone. A file that has none, or one the map does not know
 * yet, opens as the entry it is, over its folder's stone, or where that has no node over the one they
 * stand on (step 2). Files has it as before where there is no such river, where its drive is not on the
 * map, a folder without a node, and all of it for whoever is in Files.
 *
 * As `open-setting.ts`: nothing is kept before the person has let go of the room and of the file they
 * are in, and nothing of a view is imported here.
 */
import { logFailure } from "@/lib/failure";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import type { ReadOnlyListingVm } from "@/lib/ipc/gen/ReadOnlyListingVm";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { entryKey, leafNames } from "@/lib/leaf-key";
import { nodeLink } from "@/lib/links/keeper-link";
import { canLandOnRiverNow, landOnRiverNodeNow, mapTurn } from "@/lib/places/requested-place";
import { type FilesTarget, showEntryInFiles } from "@/lib/stores/files-target";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";
import { hasViewDoor, primaryViewStore } from "@/lib/stores/primary-view";

/** Where an entry lies, and its node where it has one the map can stand on. */
export interface EntryPlace extends Omit<FilesTarget, "seq"> {
  node: string | null;
  /** Of a file that was found there: its path in the drive, and its folder's node where that has one. */
  bare?: { path: string; folder: string | null };
}

/** The node of `entry` that the map can go to: none of an archived or a merged one. */
export function standingNode(entry: Pick<ReadOnlyEntryVm, "node"> | undefined): string | null {
  const node = entry?.node;
  return node != null && node.lifecycle === "active" ? node.id : null;
}

/** What the listing of its folder says of `entry`. */
export const placeOnMap = (
  entry: ReadOnlyEntryVm | undefined,
  { collection }: Pick<ReadOnlyListingVm, "collection">,
): Pick<EntryPlace, "node" | "bare"> => ({
  node: standingNode(entry),
  bare:
    entry === undefined || entry.kind === "folder"
      ? undefined
      : { path: entry.path, folder: collection ?? null },
});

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
 * stands there, `inFiles` where the map has neither its node nor its drive; without it the map says so.
 * `may` is asked on the way, before anything moves.
 */
export function openOnItsStone(
  place: EntryPlace,
  inFiles: (() => void) | undefined,
  shown?: () => void,
  may?: () => boolean,
): boolean {
  if (primaryViewStore.getState().view === "files") return false;
  const { domain, entryId, node, bare } = place;
  const how = { open: may ?? true, onArrive: shown };
  const asEntry = () =>
    bare !== undefined &&
    landOnRiverNodeNow(bare.folder === null ? "" : nodeLink(domain, bare.folder), {
      ...how,
      onMissing: inFiles,
      bare: { domain, entryId, path: bare.path },
    });
  const { openLeaf } = leafDraftsStore.getState();
  // One that was opened so, and has got a node since, is open under the name it has.
  const isOpen = openLeaf?.bare === true && leafNames(openLeaf).includes(entryKey(domain, entryId));
  if (node === null || isOpen) return asEntry();
  return landOnRiverNodeNow(nodeLink(domain, node), {
    ...how,
    onMissing: bare === undefined ? inFiles : () => void (asEntry() || inFiles?.()),
  });
}

/** Show `target` in Files, keeping what is being written; a room that stands asks for itself. */
export function openInFiles(target: Omit<FilesTarget, "seq">): void {
  if (hasViewDoor() && primaryViewStore.getState().view !== "files") showEntryInFiles(target);
  else leaveKeepingDrafts(() => showEntryInFiles(target));
}

/** `target` as its folder lists it; as nothing the river could show where that is not asked. */
export async function withNode(target: Omit<FilesTarget, "seq">): Promise<EntryPlace> {
  if (primaryViewStore.getState().view !== "files" && canLandOnRiverNow()) {
    try {
      const listing = await filesReadonlyListAll(target.domain, target.drive, target.folder);
      const entry = listing.entries.find(({ id }) => id === target.entryId);
      return { ...target, ...placeOnMap(entry, listing) };
    } catch (raw: unknown) {
      logFailure("entry.listFolder")(raw);
    }
  }
  return { ...target, node: null };
}

/** Open the entry `target` names, unless another was asked for or the person went elsewhere meanwhile. */
export async function openEntry(target: Omit<FilesTarget, "seq">): Promise<void> {
  const still = asking();
  const place = await withNode(target);
  if (!still()) return;
  const inFiles = () => openInFiles(target);
  if (!openOnItsStone(place, inFiles)) inFiles();
}
