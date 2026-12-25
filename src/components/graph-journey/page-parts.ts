/**
 * What Keeperbook draws on the map, as keeper's shell brings it (`JourneyShell.keeperbook`), each part loaded when it is
 * wanted: a page's preview, a notebook's shelf and bar, a page's facts. Absent where the shell has none, as on the web; then a
 * page is a file like any other.
 */
import { createContext } from "react";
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

export const PagePartsContext = createContext<PageParts>(NO_PAGE_PARTS);
