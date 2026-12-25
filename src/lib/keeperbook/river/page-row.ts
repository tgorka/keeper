/**
 * What the river's list knows of a row: its title and its extension. The node of a page is called as the page is
 * (`session/on-the-map.ts`), so its extension has to say what it is: `page` for a `*.page.html`. One from before may still
 * have its file's whole name. This stands in the river's own chunk: nothing here may load more.
 */
import { isPageName, pageTitle } from "../page-name";

/** What `graph.find` is to answer as the extension of a page's file. */
export const PAGE_EXTENSION = "page";

/** The page's title when the row is one of Keeperbook, else `null`. */
export const pageRowTitle = (title: string, extension?: string | null): string | null =>
  isPageName(title) ? pageTitle(title) : extension === PAGE_EXTENSION ? title : null;

/**
 * Whether a stone may be a notebook, by the title of the folder it lies in: only then is it worth asking the drive.
 * Folders lose the number in front of their name in a title, and may gain a capital.
 */
export const mayBeNotebook = (parentTitle: string | null | undefined): boolean =>
  parentTitle?.trim().toLowerCase() === "notebooks";
