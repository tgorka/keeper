/**
 * Two versions of one file that a press on `Compare` opens beside each other, as one id the map hands back
 * to the module that gave it, and whether both are here to be read. Pure. An id of a conflict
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

export const NOT_HERE_NOT_READ =
  "Not every version of this file is on this device, and none is fetched for a comparison.";

/** A file can be on this device with the bytes of an older version, until the newest have come. */
export const NEWEST_NOT_READ =
  "The newest text of one of them has not come to this device yet, and none is fetched for a comparison.";

/** The server has not got what was saved here, and a comparison is between contents that it has. */
export const UNSENT_NOT_READ =
  "What was written into one of them on this device is not sent yet, so a comparison would leave it out.";

/** Why the texts of `versions` are not compared: none is fetched for that. `null` where the newest of each is here. */
export function whyNotRead(
  versions: readonly Pick<ReadOnlyEntryVm, "local" | "behind" | "unsent">[],
): string | null {
  if (versions.some(({ local }) => local.state.kind !== "materialized")) return NOT_HERE_NOT_READ;
  if (versions.some(({ unsent }) => unsent)) return UNSENT_NOT_READ;
  return versions.some(({ behind }) => behind !== undefined) ? NEWEST_NOT_READ : null;
}
