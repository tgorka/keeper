/** Whether a page that was made this moment has its file on the drive, and what the drive calls it (story 3.4). */
import { logFailure } from "@/lib/failure";
import { type JournalHead, journalStore } from "./journal-store";
import { presentId, unsentHere } from "./open-page";
import type { DomainTarget } from "./page-files";
import { isLocalId, orNull } from "./page-session";
import { principalNow } from "./principal";

const logKept = logFailure("keeperbook.madePage");

/**
 * The entry the drive gave the page that began as `entryId`; `null` while it has no file of it. One that waits in this
 * device's queue has a name already, and is not there: its journal says so, also when nobody has the page open any more.
 */
export async function madeEntry(target: DomainTarget, entryId: string): Promise<string | null> {
  const entry = presentId(target, entryId);
  if (isLocalId(entry)) return null;
  const waits = ({ unborn, entryId: its, server, domain }: JournalHead) =>
    unborn && its === entry && server === target.server && domain === target.domain;
  if (unsentHere().some(waits)) return null;
  const principal = principalNow();
  const kept =
    principal === null ? null : await journalStore().heads(principal).catch(orNull(logKept));
  return kept?.some(waits) ? null : entry;
}
