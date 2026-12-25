/**
 * What Keeperbook draws on the map, as keeper's shell brings it (`JourneyShell.keeperbook`), each part loaded when it is
 * wanted: a page's preview, a notebook's shelf and bar, a page's facts. Absent where the shell has none, as on the web; then a
 * page is a file like any other.
 */
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { mayBeNotebook, pageRowTitle } from "@/lib/keeperbook/river/page-row";
import type { PagePlace } from "@/lib/stores/keeperbook";
import type { Atlas, FinderHit, Place } from "./atlas";
import { type PressedPart, pressedPart } from "./pressed";
import type { JourneyShell } from "./shell-port";

type Port = NonNullable<JourneyShell["keeperbook"]>;
type Part<Load extends (...given: never[]) => unknown> = PressedPart<Awaited<ReturnType<Load>>>;

export interface PageParts {
  readonly preview: Part<Port["loadPagePreview"]>;
  readonly notebook: Part<Port["loadNotebook"]>;
  readonly shelf: Part<Port["loadNotebookShelf"]>;
  readonly facts: Part<Port["loadPageFacts"]>;
}

/** Nothing brings them here, and nobody asks. */
const never = (): Promise<never> => Promise.reject(new Error("no Keeperbook here"));
export const NO_PAGE_PARTS: PageParts = {
  preview: pressedPart("this page", never),
  notebook: pressedPart("this notebook", never),
  shelf: pressedPart("the shelf", never),
  facts: pressedPart("this page", never),
};

const made = new WeakMap<Port, PageParts>();

/** One set for each port, however often the map is mounted. */
export function pagePartsOf(port: Port | undefined): PageParts {
  if (port === undefined) return NO_PAGE_PARTS;
  const known = made.get(port);
  if (known !== undefined) return known;
  const parts: PageParts = {
    preview: pressedPart("this page", port.loadPagePreview),
    notebook: pressedPart("this notebook", port.loadNotebook),
    shelf: pressedPart("the shelf", port.loadNotebookShelf),
    facts: pressedPart("this page", port.loadPageFacts),
  };
  made.set(port, parts);
  return parts;
}

/** Whether there are any. */
export const hasPageParts = (parts: PageParts): boolean => parts !== NO_PAGE_PARTS;

interface NodeAt {
  server: string;
  domain: string;
  node: string;
}
const lies = ({ drive, id }: Place): NodeAt => ({
  server: drive.server,
  domain: drive.domain,
  node: id,
});

/** Where the page `hit` is lies, for what Keeperbook says of it; `null` for any other file, or where nothing says it. */
export const pageAt = (
  parts: PageParts,
  hit: FinderHit | null | undefined,
  at: Place | null,
): NodeAt | null =>
  hit != null &&
  at !== null &&
  hasPageParts(parts) &&
  pageRowTitle(hit.node.title, hit.fileExtension) !== null
    ? lies(at)
    : null;

export interface MaybeNotebook {
  at: NodeAt;
  /** Opens a page the map may have no node of yet. */
  onOpenPage(page: PagePlace): Promise<void>;
}

/** The stone `id` where it may be a notebook: a folder of one drive in a folder of that name. */
export function maybeNotebook(
  path: readonly GraphRiverNodeVm[],
  atlas: Atlas | null,
  id: string,
  onOpenPage: MaybeNotebook["onOpenPage"] | undefined,
): MaybeNotebook | null {
  const above = path[path.findIndex((node) => node.id === id) - 1];
  if (onOpenPage === undefined || !mayBeNotebook(above?.title)) return null;
  const places = atlas?.placesOf(id) ?? [];
  return places.length === 1 ? { at: lies(places[0]), onOpenPage } : null;
}
