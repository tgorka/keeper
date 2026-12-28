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
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { pathLink } from "@/lib/links/keeper-link";
import type { NoteId } from "@/lib/notes/gone";
import type { KeptOpenLeaf } from "@/lib/stores/leaf-drafts";

export type LeafKey = `node ${string}` | `entry ${string}` | `note ${string}`;

const noteKey = ({ vaultId, noteId }: NoteId): LeafKey => `note ${vaultId} ${noteId}`;
export const entryKey = (domain: string, entryId: string): LeafKey => `entry ${domain} ${entryId}`;
const nodeKey = (drive: DomainVm | undefined, id: string): LeafKey =>
  `node ${drive?.server} ${drive?.domain} ${id}`;

/** A file of a drive for which the map has no node, as whoever names it knows it. */
export interface BareEntry {
  domain: string;
  entryId: string;
  /** Its path in the drive. */
  path: string;
}

/** A note of a vault, which its own editor opens whether or not a drive or the map knows its file. */
export interface BareNote extends NoteId {
  title: string;
  /** The drive its vault is a folder of, and its path there, as far as they are known. */
  domain?: string;
  path?: string;
  /** What keeper has to tell the person who had it made. */
  notices?: readonly string[];
}

export type BareFile = BareEntry | BareNote;

/** Where a file is that was named: at its node, else itself, over the stone of its folder where that has a node. */
export interface NamedFile {
  /** The link of its node. */
  link?: string;
  file: BareFile;
  /** The link of its folder; `""` where that has no node. */
  folder: string;
}

/** Of a note in a vault that is no folder of a drive here. */
const NO_DRIVE: DomainVm = { server: "", domain: "" };

/** A leaf for `file`. What stands where its node would is made of its name and its address in the drive. */
export function bareLeaf(file: BareFile, drive: DomainVm = NO_DRIVE): KeptOpenLeaf {
  const { domain, path } = file;
  const isNote = "vaultId" in file;
  const id = isNote ? noteKey(file) : entryKey(file.domain, file.entryId);
  const node: GraphRiverNodeVm = {
    id,
    kind: "Resource",
    link: domain === undefined || path === undefined ? "" : pathLink(domain, path),
    priority: "normal",
    title: isNote ? file.title : file.path.slice(file.path.lastIndexOf("/") + 1),
  };
  const its = isNote
    ? { note: { vaultId: file.vaultId, noteId: file.noteId } }
    : { entryId: file.entryId };
  return { node, place: { drive, id }, path: [], bare: true, ...its };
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
