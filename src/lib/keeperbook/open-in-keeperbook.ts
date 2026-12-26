/** From a file or a folder in the main window to Keeperbook itself. */
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { goToView } from "@/lib/go-to-view";
import { phoneSurfaceFor } from "@/lib/phone-surfaces";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { keeperbookStore, pageOverMap } from "@/lib/stores/keeperbook";
import { driveUsedLast, placeKey } from "./last-drive";
import { serverOf } from "./open-place";
import { pageTitle } from "./page-name";
import { type Notebook, type Shelf, ShelfFailure, type ShelfPlace } from "./shelf";

/**
 * On a phone or a tablet: the page `entryId` in Keeperbook itself, which gives it the whole screen.
 * `false` where Keeperbook is not shown there, and nothing happened.
 */
export async function openInKeeperbook(
  domain: string,
  entryId: string,
  name: string,
): Promise<boolean> {
  const { capabilities } = capabilitiesStore.getState();
  if (phoneSurfaceFor("keeperbook", capabilities) === null) return false;
  try {
    const server = await serverOf(coreClient(), domain);
    if (server === null) return false;
    keeperbookStore.getState().openPage({ server, domain, entryId, title: pageTitle(name) });
    return goToView("keeperbook");
  } catch (error: unknown) {
    logFailure("keeperbook.open")(error);
    return false;
  }
}

/** A folder on the river map, in one of the drives that have it. */
export interface MapFolder {
  readonly server: string;
  readonly domain: string;
  readonly node: string;
}

/** The path of `folder` in its drive, from what this device holds; `null` for one that is no folder of a drive. */
async function pathOf({ server, domain, node }: MapFolder): Promise<string | null> {
  try {
    const target = { server, domain };
    return (await coreClient().call("graph.view_node", { target, node })).locator?.path ?? null;
  } catch (error: unknown) {
    logFailure("keeperbook.pathOf")(error);
    return null;
  }
}

const inside = (path: string, { path: folder }: Notebook) =>
  path === folder || path.startsWith(`${folder}/`);

/**
 * Where a new page goes for a person who stands on `at`, a folder of the map in each drive that has it (none for all
 * drives together): the notebook they stand on or in; else their drive, where the shelf chooses the notebook; else
 * the drive Keeperbook shows, or the first one that can be written. Never a notebook that is only read.
 */
async function placeFor(
  at: readonly MapFolder[],
  shelf: Pick<Shelf, "drives" | "notebooks">,
): Promise<{ place: ShelfPlace; notebook: Notebook | null }> {
  const drives = await shelf.drives();
  const of = ({ server, domain }: { server: string; domain: string }) =>
    drives.filter((one) => one.server === server && one.domain === domain);
  for (const folder of at) {
    const here = of(folder);
    const path = here.length === 0 ? null : await pathOf(folder);
    if (path === null) continue;
    for (const place of here) {
      const books = await shelf.notebooks(place);
      const notebook = books.find((one) => one.writable && inside(path, one));
      if (notebook !== undefined) return { place, notebook };
    }
  }
  const { page } = keeperbookStore.getState();
  const last = driveUsedLast();
  const [place] = [
    ...at.flatMap(of),
    ...(page === null ? [] : of(page)),
    ...drives.filter((one) => placeKey(one) === last),
    ...drives,
  ];
  if (place === undefined) {
    throw new ShelfFailure("no_drive", "Choose a drive to start writing.");
  }
  return { place, notebook: null };
}

/**
 * Makes a page for whoever stands on `at` and opens it in Keeperbook over the map, ready to be written in, also
 * without a connection. Once `still` says no they have gone elsewhere: the page is made, and nobody is carried away.
 *
 * @throws {ShelfFailure} with a sentence for the person.
 */
export async function newInKeeperbook(
  at: readonly MapFolder[],
  shelf: Pick<Shelf, "drives" | "notebooks" | "createPage">,
  still: () => boolean,
): Promise<void> {
  const { place, notebook } = await placeFor(at, shelf);
  const { server, domain, id, title } = await shelf.createPage(place, notebook);
  // One they opened meanwhile stays: they may be writing on it.
  if (!still() || pageOverMap(keeperbookStore.getState())) return;
  keeperbookStore.getState().openOverMap({ server, domain, entryId: id, title });
}
