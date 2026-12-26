/**
 * What the name of a file says of a page. Nothing here loads the rest of Keeperbook: every viewer has it. Giving names is in
 * `page-naming.ts`, which only those load who do.
 */
import { PAGE_SUFFIX } from "./types";

/** What the map calls a page's file, where another has its extension; `graph.find` is to answer it so. */
export const PAGE_EXTENSION = "page";

/** A copy keeper kept of a page two versions of which clashed (`keeper-paths`' conflict names). */
export const CONFLICT = /^(.+)\.page\.sync-conflict-[^/]*\.html$/i;

export const isConflictCopy = (name: string): boolean => CONFLICT.test(name);

/** Whether the file `name` is a page of Keeperbook, a conflict copy of one too. */
export const isPageName = (name: string): boolean =>
  (name.length > PAGE_SUFFIX.length && name.toLowerCase().endsWith(PAGE_SUFFIX)) ||
  isConflictCopy(name);

/** The title of the page in the file `name`. */
export function pageTitle(name: string): string {
  const conflict = CONFLICT.exec(name)?.[1];
  if (conflict !== undefined) return conflict;
  return isPageName(name) ? name.slice(0, -PAGE_SUFFIX.length) : name;
}

/** Whether the HTML `text` is a page of Keeperbook, however its file is called: its first tag says so. */
export const saysPage = (text: string): boolean =>
  /<html\b[^>]*\bdata-keeper-page="/.test(text.slice(0, 2048));
