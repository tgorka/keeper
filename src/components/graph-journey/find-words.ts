/** What the map itself needs of the filters' rules; the rest comes with the chips (`find-rules.ts`). */

/** The longest text searched for, in characters, once trimmed (`find.rs` `MAX_TEXT`). */
export const MAX_TEXT = 200;

export const KINDS: { id: "Collection" | "Resource"; label: string }[] = [
  { id: "Collection", label: "Folders" },
  { id: "Resource", label: "Files" },
];

/** A text's length in characters (Unicode scalar values), as Rust's `chars().count()`. */
export function characters(text: string): number {
  return [...text].length;
}
