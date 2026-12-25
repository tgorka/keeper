/**
 * A page's text as CodeMirror's changes, which the live session counts in, and where in it an element
 * stands. The comparison itself is `page-diff.ts`: it never cuts a stroke (KB/AD-14). Two people's work is brought
 * together in `acts.ts`, by the page's own identity.
 */
import { ChangeSet, Text } from "@codemirror/state";
import { readLine } from "../format";
import { pageSplices } from "../page-diff";
import type { TextSplice } from "../types";

/** An insertion as it is, `\r` too: a plain string would have its line ends read anew. */
const exact = (insert: string): Text => Text.of(insert.split("\n"));

/** One person's splices as a change of a text of `length`. */
export const changeOf = (splices: readonly TextSplice[], length: number): ChangeSet =>
  ChangeSet.of(
    splices.map(({ from, to, insert }) => ({ from, to, insert: exact(insert) })),
    length,
  );

/** What makes `next` of `prev`: whole lines, but for the words of a text box ({@link pageSplices}). */
export const pageChangeSet = (prev: string, next: string): ChangeSet =>
  prev === next ? ChangeSet.empty(prev.length) : changeOf(pageSplices(prev, next), prev.length);

/** `change` as the model takes it: offsets of the text before, sorted, not overlapping. */
export function splicesOf(change: ChangeSet): TextSplice[] {
  const splices: TextSplice[] = [];
  change.iterChanges((from, to, _fromB, _toB, inserted) => {
    splices.push({ from, to, insert: inserted.toString() });
  });
  return splices;
}

/**
 * The element a person is at, whose place spans its line from `anchor` to `head`; `null` for none.
 * Their numbers may be of a text without the last lines here: then the nearest line of an element that
 * is as long is theirs. A place that spans nothing is the line it is in.
 */
export function elementAt(text: string, anchor: number, head = anchor): string | null {
  const start = text.lastIndexOf("\n", Math.max(0, head - 1)) + 1;
  const end = text.indexOf("\n", start);
  const here = idOn(text.slice(start, end === -1 ? text.length : end));
  const length = head - anchor;
  if (length <= 0 || (start === anchor && end === head)) return here;
  let best: { id: string; far: number } | null = null;
  for (let from = 0; from < text.length; ) {
    const to = text.indexOf("\n", from);
    if (to === -1) break;
    const far = Math.abs(from - anchor);
    if (to - from === length && (best === null || far < best.far)) {
      const id = idOn(text.slice(from, to));
      if (id !== null) best = { id, far };
    }
    from = to + 1;
  }
  return best?.id ?? here;
}

/** The element whose line this is, as the page itself reads it. */
function idOn(line: string): string | null {
  const token = readLine(line).tokens.find((one) => one.t === "element");
  return token?.id ?? null;
}

/** Where the line of element `id` stands in `text`, without its line end; `null` for nowhere. */
export function lineOfElement(text: string, id: string): { from: number; to: number } | null {
  for (let at = text.indexOf(id); at !== -1; at = text.indexOf(id, at + 1)) {
    const from = text.lastIndexOf("\n", at) + 1;
    const end = text.indexOf("\n", at);
    const to = end === -1 ? text.length : end;
    if (idOn(text.slice(from, to)) === id) return { from, to };
  }
  return null;
}
