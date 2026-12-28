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

/** Why the texts of `versions` are not compared: none is fetched for that. `null` where all are here. */
export const whyNotRead = (versions: readonly Pick<ReadOnlyEntryVm, "local">[]): string | null =>
  versions.every(({ local }) => local.state.kind === "materialized") ? null : NOT_HERE_NOT_READ;
