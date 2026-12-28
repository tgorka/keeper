/**
 * Two versions of one file that a press on `Compare` opens beside each other, as one id the map hands back
 * to the module that gave it. Pure. An id of a conflict with an outside source (`sync-conflict.ts`) begins
 * with a domain, which holds no `:`.
 */
import type { VersionThere } from "./sync-state";

type Side = Pick<VersionThere, "path" | "entryId">;

export interface VersionPair {
  domain: string;
  /** The version that kept its name. */
  kept: Side;
  copy: Side;
  /** What the copy is called on its row. */
  from: string;
}

const PAIR = "pair:";

export const pairId = ({ domain, kept, copy, from }: VersionPair): string => {
  const side = ({ path, entryId }: Side): Side => ({ path, entryId });
  return PAIR + JSON.stringify({ domain, kept: side(kept), copy: side(copy), from });
};

/** The pair `id` names; `null` where it is another module's thing. */
export const pairOf = (id: string): VersionPair | null =>
  id.startsWith(PAIR) ? (JSON.parse(id.slice(PAIR.length)) as VersionPair) : null;
