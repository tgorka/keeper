/** A page that was made this moment, on its way to the map: the river opens files by their entry in the drive. */
import { logFailure } from "@/lib/failure";
import { goToView } from "@/lib/go-to-view";
import { type JournalHead, journalStore } from "@/lib/keeperbook/session/journal-store";
import { presentId, unsentHere } from "@/lib/keeperbook/session/open-page";
import { isLocalId, orNull } from "@/lib/keeperbook/session/page-session";
import { principalNow } from "@/lib/keeperbook/session/principal";
import { keeperbookStore, type PagePlace } from "@/lib/stores/keeperbook";

/** So long the drive is given to name a page; whoever waits for paper does not wait longer. */
const NAMED_MS = 4_000;
const LOOK_MS = 100;
const logKept = logFailure("keeperbook.madePage");

/**
 * Whether the drive has no file of it yet. One that waits in this device's queue has a name already, and is not there: its
 * journal says so, also when nobody has the page open any more.
 */
async function isUnborn({ server, domain }: PagePlace, entry: string): Promise<boolean> {
  if (isLocalId(entry)) return true;
  const waits = (head: JournalHead) =>
    head.unborn && head.entryId === entry && head.server === server && head.domain === domain;
  if (unsentHere().some(waits)) return true;
  const principal = principalNow();
  if (principal === null) return false;
  const kept = await journalStore().heads(principal).catch(orNull(logKept));
  return kept?.some(waits) ?? false;
}

/** The entry the drive gave `page`; `null` while it has no file of it, as without a connection. */
export async function entryOfMade(page: PagePlace, within = NAMED_MS): Promise<string | null> {
  const until = Date.now() + within;
  for (;;) {
    const entry = presentId(page, page.entryId);
    if (!(await isUnborn(page, entry))) return entry;
    if (Date.now() >= until) return null;
    await new Promise((resolve) => setTimeout(resolve, LOOK_MS));
  }
}

/**
 * Opens `page` with `open` once the drive has it. Without a connection it is opened in Keeperbook itself, to be written on at
 * once; it comes to the map by itself later.
 */
export async function openMade(
  page: PagePlace,
  open: (page: PagePlace) => void | Promise<void>,
  within?: number,
): Promise<void> {
  const entryId = await entryOfMade(page, within);
  if (entryId !== null) return open({ ...page, entryId });
  keeperbookStore.getState().openPage(page);
  goToView("keeperbook");
}
