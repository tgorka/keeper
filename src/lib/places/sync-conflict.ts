/**
 * Which conflict a row under Sync opens (D-95): its drive, its connection and its file, as one id the map
 * hands back to the module that gave it. Pure.
 */
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionFindVm } from "@/lib/ipc/gen/ConnectionFindVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";

/** None of the three holds a `/`: two names of the contract's grammar and an entry's id. */
export const conflictId = (domain: string, name: string, entryId: string): string =>
  `${domain}/${name}/${entryId}`;

export interface ConflictAt {
  domain: string;
  /** The connection's name. */
  name: string;
  entryId: string;
  provider: ConnectionDocumentVm["provider"];
  conflict: ConnectionFindVm;
}

/**
 * The conflict `id` names as it is told now: `over` once a run looked and does not name it, `unknown` where
 * its connection does not read or nothing is known here of its runs.
 */
export function conflictAt(vm: ConnectionsVm | null, id: string): ConflictAt | "over" | "unknown" {
  const [domain, name, entryId] = id.split("/");
  const drive = vm?.drives.find((one) => one.domain === domain);
  const connection = drive?.connections.find((one) => one.name === name);
  const found = connection?.runs?.found;
  if (connection?.document == null || found == null) return "unknown";
  const conflict = found.conflicts.find((one) => one.entryId === entryId);
  if (conflict === undefined) return "over";
  return { domain, name, entryId, provider: connection.document.provider, conflict };
}
