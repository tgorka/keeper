/**
 * What is open in the map's file frame has one name (D-115, D-123): the node it is on the map, or where the map
 * has no node for it its entry in a drive, or the note it is in a vault, which no drive has yet when it was made
 * this moment. It keeps that name for as long as it is open. What becomes known of it later is written beside it
 * ({@link KeptOpenLeaf.found}), for to the frame another name is another file: it would be mounted anew, and the
 * cursor, the undo and a stroke under the pen would be gone.
 *
 * Whoever compares two open files does it here ({@link isSameLeaf}): one may be known by its entry, and the
 * other by the node that came for it since.
 */
import type { DomainVm } from "@/lib/core/gen/operations";
import type { NoteId } from "@/lib/notes/gone";
import type { KeptOpenLeaf } from "@/lib/stores/leaf-drafts";

export type LeafKey = `node ${string}` | `entry ${string}` | `note ${string}`;

export const noteKey = ({ vaultId, noteId }: NoteId): LeafKey => `note ${vaultId} ${noteId}`;
export const entryKey = (domain: string, entryId: string): LeafKey => `entry ${domain} ${entryId}`;
export const nodeKey = (drive: DomainVm | undefined, id: string): LeafKey =>
  `node ${drive?.server} ${drive?.domain} ${id}`;

/** A file of a drive for which the map has no node, as whoever names it knows it. */
export interface BareEntry {
  domain: string;
  entryId: string;
  /** Its path in the drive. */
  path: string;
  /** The row it was pressed on, which has the focus again on the way back. */
  row?: string | null;
}

/** A note of a vault, which its own editor opens whether or not a drive or the map knows its file. */
export interface BareNote extends NoteId {
  title: string;
  /** Its path in the vault. */
  inVault?: string;
  /** The drive its vault is a folder of, and its path, its entry and its node there, as far as they are known. */
  domain?: string;
  path?: string;
  entryId?: string;
  node?: string;
  /** What keeper has to tell the person who had it made. */
  notices?: readonly string[];
}

export type BareFile = BareEntry | BareNote;

/** Where a file is that was named: at its node, else itself, over the stone of its folder where that has a node. */
export interface NamedFile {
  file: BareFile;
  /** The link of its folder; `""` where that has no node. */
  folder: string;
  /** Runs where it was made and nobody came to see it. */
  unseen?(): void;
}

/** The leaf as the map knows it: `null` while it has no node for the file. */
export const knownLeaf = <Leaf extends KeptOpenLeaf>(leaf: Leaf) =>
  leaf.bare ? (leaf.found ?? null) : leaf;

/** What a walk and a store keep of a leaf. */
export const keptLeaf = ({ node, place, path, ...of }: KeptOpenLeaf): KeptOpenLeaf =>
  of.bare
    ? { node, place, path, entryId: of.entryId, note: of.note, bare: true, found: of.found }
    : { node, place, path };

type Named = Pick<KeptOpenLeaf, "node"> & Partial<KeptOpenLeaf>;

/** All that a leaf is known by, first the name it was opened by. */
export function leafNames({ node, place, entryId, bare, found }: Named): string[] {
  const names: string[] = bare
    ? [node.id]
    : [nodeKey(place?.drive, place?.id ?? node.id), nodeKey(place?.drive, node.id)];
  if (place !== undefined && entryId !== undefined)
    names.push(entryKey(place.drive.domain, entryId));
  if (found !== undefined) names.push(nodeKey(found.place.drive, found.place.id));
  return names;
}

export const leafKey = (leaf: Named): string => leafNames(leaf)[0];

/** Whether both are one file; `null` is none at all. */
export function isSameLeaf(a: Named | null, b: Named | null): boolean {
  if (a === null || b === null) return a === b;
  const names = leafNames(b);
  return leafNames(a).some((name) => names.includes(name));
}
