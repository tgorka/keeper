import type { PageEntry } from "@/lib/keeperbook/shelf";
import type { PagePlace } from "@/lib/stores/keeperbook";

/** Where the page of the shelf is, for whoever opens it. */
export const placeOfEntry = ({ server, domain, id, title }: PageEntry): PagePlace => ({
  server,
  domain,
  entryId: id,
  title,
});
