import { useEffect, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import type { Notebook, ShelfPlace } from "@/lib/keeperbook/shelf";
import { keeperbookShelf } from "./shelf-host";

const logBook = logFailure("keeperbook.ownNotebook");

/**
 * The notebook the page at `path` lies in, while this person may write in it: there, and nowhere else, another page is made
 * beside it. `null` for a page in any other folder, whose new page would go to a notebook nobody named, and until it is known.
 */
export function useOwnNotebook(
  place: ShelfPlace | null,
  path: () => string | undefined,
): Notebook | null {
  const [own, setOwn] = useState<Notebook | null>(null);
  const latest = useRef(path);
  latest.current = path;
  const { server, domain, drive } = place ?? {};
  useEffect(() => {
    if (server === undefined || domain === undefined || drive === undefined) return;
    let gone = false;
    const shelf = keeperbookShelf();
    const read = () => {
      shelf.notebooks({ server, domain, drive }).then((books) => {
        if (gone) return;
        const now = latest.current() ?? "";
        const folder = now.slice(0, Math.max(0, now.lastIndexOf("/")));
        const found = books.find((one) => one.writable && one.path === folder) ?? null;
        setOwn((before) =>
          before?.id === found?.id && before?.path === found?.path ? before : found,
        );
      }, logBook);
    };
    read();
    const stop = shelf.subscribe(read);
    return () => {
      gone = true;
      stop();
      setOwn(null);
    };
  }, [server, domain, drive]);
  return own;
}
