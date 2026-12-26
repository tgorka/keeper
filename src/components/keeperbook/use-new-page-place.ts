import { useEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import type { Notebook, Shelf, ShelfPlace } from "@/lib/keeperbook/shelf";
import { keeperbookShelf } from "./shelf-host";

const logPlace = logFailure("keeperbook.newPagePlace");

/** Where a page made beside another one goes. */
export interface NewPagePlace {
  readonly place: ShelfPlace;
  /** `null`: the page beside it lies in no notebook, and the shelf chooses one. The new page says in which it is. */
  readonly notebook: Notebook | null;
}

/**
 * Where a page made beside the one at `path` goes: into its notebook. `null` where that may only be read, since a page that
 * went to another notebook would be lost to who made it, and for a page in no notebook on a drive that may only be read.
 */
export async function newPagePlace(
  shelf: Shelf,
  place: ShelfPlace,
  path: string,
): Promise<NewPagePlace | null> {
  const folder = path.slice(0, Math.max(0, path.lastIndexOf("/")));
  const notebook = (await shelf.notebooks(place)).find((one) => one.path === folder);
  if (notebook !== undefined) return notebook.writable ? { place, notebook } : null;
  // A file's own window may not ask which drives may be written; the drive says no itself, if it must.
  const drives = await shelf.drives().catch((error: unknown) => {
    logPlace(error);
    return [place];
  });
  const writable = drives.some(
    ({ server, domain, drive }) =>
      server === place.server && domain === place.domain && drive === place.drive,
  );
  return writable ? { place, notebook: null } : null;
}

/** The same for the page that is open, as long as it is; `null` until it is known. */
export function useNewPagePlace(
  place: ShelfPlace | null,
  path: () => string | undefined,
): NewPagePlace | null {
  const [found, setFound] = useState<NewPagePlace | null>(null);
  const latest = useRef(path);
  latest.current = path;
  const { server, domain, drive } = place ?? {};
  useEffect(() => {
    if (server === undefined || domain === undefined || drive === undefined) return;
    let gone = false;
    const shelf = keeperbookShelf();
    const read = () => {
      const at = latest.current();
      if (at === undefined) return;
      newPagePlace(shelf, { server, domain, drive }, at).then((next) => {
        if (gone) return;
        const same = (one: NewPagePlace | null) => JSON.stringify(one?.notebook);
        setFound((before) => (same(before) === same(next) ? before : next));
      }, logPlace);
    };
    read();
    const stop = shelf.subscribe(read);
    return () => {
      gone = true;
      stop();
      setFound(null);
    };
  }, [server, domain, drive]);
  return found;
}
