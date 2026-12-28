/**
 * A file that is named elsewhere and may have no node on the map, as the leaf its file frame would open
 * (`leaf-key.ts`), and whether it is open there already. For whoever opens one: the map itself makes none.
 */
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { type BareFile, entryKey, leafNames, nodeKey, noteKey } from "@/lib/leaf-key";
import { nodeLink, pathLink } from "@/lib/links/keeper-link";
import { type KeptOpenLeaf, leafDraftsStore } from "@/lib/stores/leaf-drafts";

/** Of a note in a vault that is no folder of a drive here. */
const NO_DRIVE: DomainVm = { server: "", domain: "" };

/** A leaf for `file`. What stands where its node would is made of its name and its address in the drive. */
export function bareLeaf(file: BareFile, drive: DomainVm = NO_DRIVE): KeptOpenLeaf {
  const { domain, path, entryId } = file;
  const isNote = "vaultId" in file;
  const id = isNote ? noteKey(file) : entryKey(file.domain, file.entryId);
  const node: GraphRiverNodeVm = {
    id,
    kind: "Resource",
    link: domain === undefined || path === undefined ? "" : pathLink(domain, path),
    priority: "normal",
    title: isNote ? file.title : file.path.slice(file.path.lastIndexOf("/") + 1),
  };
  const note = isNote
    ? { vaultId: file.vaultId, noteId: file.noteId, path: file.inVault }
    : undefined;
  return { node, place: { drive, id }, path: [], bare: true, entryId, note };
}

/** The link of its node; `null` while the map has none that is known of. */
export const linkOf = (file: BareFile): string | null =>
  "node" in file && file.node !== undefined && file.domain !== undefined
    ? nodeLink(file.domain, file.node)
    : null;

/** Whether it is open on the map, by whatever name: as the note, the entry or the node it is. */
export function isOpenNow(file: BareFile): boolean {
  const { openLeaf } = leafDraftsStore.getState();
  if (openLeaf === null) return false;
  const { drive } = openLeaf.place;
  const here = file.domain === drive.domain ? drive : undefined;
  const names = leafNames(bareLeaf(file, here));
  if (here !== undefined && "node" in file && file.node !== undefined) {
    names.push(nodeKey(here, file.node));
  }
  return leafNames(openLeaf).some((name) => names.includes(name));
}
