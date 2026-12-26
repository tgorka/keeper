import { useEffect, useState } from "react";
import { type CoreClient, coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { type NodeAt, type PageHere, pageHere } from "@/lib/keeperbook/river/page-of-node";
import type { Shelf } from "@/lib/keeperbook/shelf";

/** How long a row is stayed on before its page is read: a held arrow key passes many. */
const REST_MS = 90;

export type Here =
  | { readonly kind: "reading" }
  /** This device has no copy of it. */
  | { readonly kind: "missing" }
  | { readonly kind: "failed" }
  | { readonly kind: "here"; readonly page: PageHere };

/** The page `at`, read once somebody rests on it and again when something of Keeperbook changed. */
export function usePageHere(shelf: Shelf, at: NodeAt, client: CoreClient = coreClient()): Here {
  const { server, domain, node } = at;
  const [here, setHere] = useState<Here>({ kind: "reading" });
  useEffect(() => {
    let gone = false;
    let reading = 0;
    const read = () => {
      reading += 1;
      const own = reading;
      const tell = (next: (before: Here) => Here) => {
        if (!gone && own === reading) setHere(next);
      };
      pageHere(client, shelf, { server, domain, node }).then(
        (page) =>
          tell((before) =>
            page === null
              ? { kind: "missing" }
              : // The very same text is no news: its picture stands.
                before.kind === "here" && before.page.revision === page.revision
                ? before
                : { kind: "here", page },
          ),
        (error: unknown) => {
          logFailure("keeperbook.river")(error);
          // What was read before still stands.
          tell((before) => (before.kind === "here" ? before : { kind: "failed" }));
        },
      );
    };
    setHere({ kind: "reading" });
    const rest = setTimeout(read, REST_MS);
    const stop = shelf.subscribe(read);
    return () => {
      gone = true;
      clearTimeout(rest);
      stop();
    };
  }, [client, shelf, server, domain, node]);
  return here;
}
