/**
 * A folder as both sides spell it: a disk may keep a letter and its accent apart, and a role may name
 * its folder in other capitals. A drive has no two folders that differ in these alone.
 */
export const spelled = (path: string): string =>
  path.split("/").filter(Boolean).join("/").normalize("NFC").toLowerCase();
