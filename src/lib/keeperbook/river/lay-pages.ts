/** Which of a notebook's rows are its pages, and in which order they lie on the shelf. */
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import type { PageEntry } from "../shelf";

/** A row of the river's list, as much of it as is needed here (`FinderHit`). */
export interface RiverHit {
  readonly node: Pick<GraphRiverNodeVm, "id" | "title" | "date">;
}

/** The orders of the river's list. */
export type RiverSort = "updated" | "order" | "date" | "title" | (string & {});

export interface TilePage<H extends RiverHit = RiverHit> {
  readonly page: PageEntry;
  /** Its row on the map, `null` while it has no node. */
  readonly hit: H | null;
}

/**
 * A page and its row are the same node. Every row that is no page of the notebook is in `rest`, in the river's order: nothing
 * is lost between the two. `more`: the river has not read all its rows yet.
 */
export function layPages<H extends RiverHit>(
  pages: readonly PageEntry[],
  items: readonly H[],
  sort: RiverSort,
  more = false,
): { readonly tiles: readonly TilePage<H>[]; readonly rest: readonly H[] } {
  const rows = new Map(items.map((hit, at) => [hit.node.id, { hit, at }]));
  const laid = pages.map((page) => {
    const row = rows.get(page.nodeId ?? "");
    // Its row comes with a later part of the list. What the map does not know at all was made this moment, and stands first.
    const later = more && page.nodeId != null;
    return { page, hit: row?.hit ?? null, at: row?.at ?? (later ? items.length : -1) };
  });
  // The second version of a page that clashed gets no node: it stands behind the first one, wherever that is.
  for (const copy of laid.filter(({ page }) => page.conflictCopy)) {
    const first = laid.find(({ page }) => !page.conflictCopy && page.title === copy.page.title);
    if (copy.hit === null && first !== undefined) copy.at = first.at + 0.5;
  }
  laid.sort((a, b) => a.at - b.at || b.page.changedMs - a.page.changedMs);
  if (sort === "title") laid.sort((a, b) => a.page.title.localeCompare(b.page.title));
  const taken = new Set(laid.map(({ hit }) => hit));
  return {
    tiles: laid.map(({ page, hit }) => ({ page, hit })),
    rest: items.filter((hit) => !taken.has(hit)),
  };
}
