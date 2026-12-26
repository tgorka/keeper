/** How a page may be called, and what a rename leaves of its name. */
import { CONFLICT, isConflictCopy, isPageName } from "./page-name";
import { PAGE_SUFFIX } from "./types";

/**
 * `name` before its ending, and the ending with its dot. The whole ending of a page is one, `.page.html` and that of a
 * conflict copy: whoever changes a name in front of it leaves the file what it is (`keeper-files-api`, `split_ending`).
 */
export function splitEnding(name: string): readonly [stem: string, ending: string] {
  const at = isPageName(name)
    ? (CONFLICT.exec(name)?.[1].length ?? name.length - PAGE_SUFFIX.length)
    : name.lastIndexOf(".");
  return at > 0 ? [name.slice(0, at), name.slice(at)] : [name, ""];
}

/**
 * How the page in the file `current` is called once somebody typed `typed` for it: a page, whatever was typed, with its
 * ending once. A conflict copy stays one until its ending is typed as a page's. `null` where `current` is no page, and
 * `""` where no name was typed.
 */
export function renamedPage(typed: string, current: string): string | null {
  if (!isPageName(current)) return null;
  const name = typed.trim();
  if (isConflictCopy(name)) return name;
  const stem = name.replace(/(?:\.page|\.html)+$/i, "").trim();
  if (stem === "") return "";
  return `${stem}${isConflictCopy(current) && stem === name ? splitEnding(current)[1] : PAGE_SUFFIX}`;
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
