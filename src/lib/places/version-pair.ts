/**
 * Two versions of one file that a press on `Compare` opens beside each other, as one id the map hands back
 * to the module that gave it, and whether their texts may be read for that at all. Pure. An id of a conflict
 * with an outside source (`sync-conflict.ts`) begins with a domain, which holds no `:`.
 */
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";

type Side = Pick<ReadOnlyEntryVm, "path" | "id">;

export interface VersionPair {
  domain: string;
  drive: string;
  /** The version that kept its name. */
  kept: Side;
  copy: Side;
  /** What the copy is called on its row. */
  from: string;
}

const PAIR = "pair:";

export const pairId = ({ domain, drive, kept, copy, from }: VersionPair): string => {
  const side = ({ path, id }: Side): Side => ({ path, id });
  return PAIR + JSON.stringify({ domain, drive, kept: side(kept), copy: side(copy), from });
};

/** The pair `id` names; `null` where it is another module's thing. */
export const pairOf = (id: string): VersionPair | null =>
  id.startsWith(PAIR) ? (JSON.parse(id.slice(PAIR.length)) as VersionPair) : null;

export const PRIVATE_NOT_READ =
  "This file is marked private, so its text is not read for a comparison. Open each version by itself.";
export const NOT_HERE_NOT_READ =
  "Not every version of this file is on this device, and none is fetched for a comparison.";

/** `keeper_notes::tags::is_private`. */
const isPrivate = (tag: string): boolean => tag === "private" || tag.startsWith("private/");

/** Why the texts of `versions` are not read to be compared; `null` where they are. */
export function whyNotRead(
  versions: readonly Pick<ReadOnlyEntryVm, "tags" | "local">[],
): string | null {
  if (versions.some(({ tags }) => tags.some(isPrivate))) return PRIVATE_NOT_READ;
  return versions.every(({ local }) => local.state.kind === "materialized")
    ? null
    : NOT_HERE_NOT_READ;
}
