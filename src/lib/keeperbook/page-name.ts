/** What the name of a file says of a page. Nothing here loads the rest of Keeperbook. */
import { PAGE_SUFFIX } from "./types";

/** What the map calls a page's file, where another has its extension; `graph.find` is to answer it so. */
export const PAGE_EXTENSION = "page";

/** A copy keeper kept of a page two versions of which clashed (`keeper-paths`' conflict names). */
const CONFLICT = /^(.+)\.page\.sync-conflict-[^/]*\.html$/i;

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

/** The most a name may have: room for a number, the suffix and a conflict copy's mark in 255 bytes. */
const NAME_BYTES = 160;

/** `typed` as a file or a folder can be called, `null` where nothing is left of it. */
export function safeName(typed: string): string | null {
  // biome-ignore lint/suspicious/noControlCharactersInRegex: control characters are what goes.
  const plain = typed.replace(/[/\\\u0000-\u001f\u007f\ufffd]+/g, "-").replace(/\s+/g, " ");
  let name = plain.trim().replace(/^\.+/, "").trim();
  while (new TextEncoder().encode(name).length > NAME_BYTES) name = [...name].slice(0, -1).join("");
  name = name.trim();
  return name === "" || /^-+$/.test(name) ? null : name;
}

/** As a drive compares names: two that differ in case or Unicode form alone are one. */
export const foldName = (name: string): string =>
  // Up first: `Straße` and `STRASSE` are one name to the drive.
  name.normalize("NFC").toUpperCase().toLowerCase().normalize("NFC");
