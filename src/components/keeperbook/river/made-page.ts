/** A page that was made this moment, on its way to the map: the river opens files by their entry in the drive. */
import { goToView } from "@/lib/go-to-view";
import { type Notebook, type Shelf, ShelfFailure } from "@/lib/keeperbook/shelf";
import { keeperbookStore, type PagePlace } from "@/lib/stores/keeperbook";

/** A press that leads to a page, which is there only later. Whoever goes on meanwhile stays where they went. */
export interface PagePress {
  /** They went on, or pressed something else. */
  readonly gone: () => boolean;
  readonly open: (page: PagePlace) => void | Promise<void>;
}

/** `notebook` as it is at this moment, to be written in. The right to may have gone since it was shown. */
export async function toWriteIn(shelf: Shelf, notebook: Notebook): Promise<Notebook> {
  const now = (await shelf.notebooks(notebook)).find(({ id }) => id === notebook.id);
  if (now === undefined) throw new ShelfFailure("failed", "This notebook is not here any more.");
  if (!now.writable) throw new ShelfFailure("failed", "You can only read this notebook.");
  return now;
}

/** So long the drive is given to name a page; whoever waits for paper does not wait longer. */
const NAMED_MS = 4_000;
const LOOK_MS = 100;

/** The entry the drive gave `page`; `null` while it has no file of it, as without a connection. */
export async function entryOfMade(
  page: PagePlace,
  within = NAMED_MS,
  gone = () => false,
): Promise<string | null> {
  const until = Date.now() + within;
  // Whoever made the page has the session already.
  const { madeEntry } = await import("@/lib/keeperbook/session/made");
  for (;;) {
    const entry = await madeEntry(page, page.entryId);
    if (entry !== null || gone() || Date.now() >= until) return entry;
    await new Promise((resolve) => setTimeout(resolve, LOOK_MS));
  }
}

/** Opens `page` in Keeperbook's own view, where a page needs no node on the map. */
export function openAside(page: PagePlace): void {
  keeperbookStore.getState().openPage(page);
  goToView("keeperbook");
}

/**
 * Leads `press` to `page` once the drive has it. Without a connection it is opened in Keeperbook itself, to be written on at
 * once; it comes to the map by itself later, as it does for whoever went on.
 */
export async function openMade(page: PagePlace, press: PagePress, within?: number): Promise<void> {
  const entryId = await entryOfMade(page, within, press.gone);
  if (press.gone()) return;
  if (entryId !== null) return press.open({ ...page, entryId });
  openAside(page);
}
