/**
 * What changed between two versions of a page, told in whole lines (KB/AD-2). A comparison letter by letter finds
 * likeness between two different strokes and tells one as an edit of the other; a third person who removes the first
 * then takes letters out of the second. Here every line has an identity of its own and is compared with nothing
 * but itself; letters are compared only inside a text box.
 */
import { type Found, type Husk, type Line, type LineToken, readLines } from "./format";
import { htmlTokens } from "./sanitize";
import type { TextSplice } from "./types";
import { diffTokens } from "./words";

/** The one thing that stands on a line, whatever loose letters a merge left around it. */
function soleToken(line: Line): LineToken | null {
  return line.tokens.length === 1 ? line.tokens[0] : null;
}

function isBox(token: LineToken | null): token is Found | Husk {
  return token?.t === "husk" || (token?.t === "element" && token.element.type === "text");
}

/** A name for each line, no name twice: a closing line belongs to its band, a box is known by the id of its line. */
function names(lines: readonly Line[]): string[] {
  const times = new Map<string, number>();
  let band = "";
  return lines.map((line) => {
    const token = soleToken(line);
    let name = line.text;
    if (isBox(token)) {
      name = `box ${token.lineId}`;
    } else if (token !== null) {
      if (token.t === "open") band = token.value;
      name = token.t === "close" ? `end of ${band}` : line.text.slice(token.from, token.to).trim();
    }
    const time = times.get(name) ?? 0;
    times.set(name, time + 1);
    return `${time} ${name}`;
  });
}

/** The longest run of lines that stand in both versions in the same order, as pairs of indices. */
function anchors(old: readonly string[], next: readonly string[]): [number, number][] {
  const places = new Map(next.map((name, i) => [name, i]));
  /** For each length the pair with which the best run of that length ends, and what comes before it. */
  const ends: { readonly pair: [number, number]; readonly before: number }[] = [];
  const best: number[] = [];
  old.forEach((name, i) => {
    const place = places.get(name);
    if (place === undefined) return;
    let low = 0;
    let high = best.length;
    while (low < high) {
      const mid = (low + high) >> 1;
      if (ends[best[mid]].pair[1] < place) low = mid + 1;
      else high = mid;
    }
    ends.push({ pair: [i, place], before: low === 0 ? -1 : best[low - 1] });
    best[low] = ends.length - 1;
  });
  const out: [number, number][] = [];
  for (let at = best[best.length - 1] ?? -1; at >= 0; at = ends[at].before) out.push(ends[at].pair);
  return out.reverse();
}

/** Splices from `before` to `after`: sorted, not overlapping, in offsets of `before`. */
export function pageSplices(before: string, after: string): TextSplice[] {
  if (before === after) return [];
  const old = readLines(before);
  const next = readLines(after);
  const out: TextSplice[] = [];
  let oldLine = 0;
  let nextLine = 0;
  let at = 0;
  const pairs = anchors(names(old), names(next));
  pairs.push([old.length, next.length]);
  for (const [i, k] of pairs) {
    const from = at;
    for (; oldLine < i; oldLine += 1) at += old[oldLine].text.length;
    let insert = "";
    for (; nextLine < k; nextLine += 1) insert += next[nextLine].text;
    if (at > from || insert !== "") out.push({ from, to: at, insert });
    if (i === old.length) break;
    if (old[i].text !== next[k].text) out.push(...withinLine(at, old[i], next[k]));
    at += old[i].text.length;
    oldLine = i + 1;
    nextLine = k + 1;
  }
  return out;
}

/** Changes inside one line: the loose letters around the element, a box's attributes as one piece, its words. */
function withinLine(start: number, before: Line, after: Line): TextSplice[] {
  const old = soleToken(before);
  const next = soleToken(after);
  const out: TextSplice[] = [];
  const piece = (from: number, to: number, nextFrom: number, nextTo: number) => {
    const letters = htmlTokens(before.text.slice(from, to));
    const offsets = [start + from];
    for (const letter of letters) offsets.push(offsets[offsets.length - 1] + letter.length);
    for (const edit of diffTokens(letters, htmlTokens(after.text.slice(nextFrom, nextTo)))) {
      out.push({ from: offsets[edit.from], to: offsets[edit.to], insert: edit.insert.join("") });
    }
  };
  if (old === null || next === null) {
    piece(0, before.text.length, 0, after.text.length);
    return out;
  }
  // The pieces cover the whole line, so that together they are the exact change.
  piece(0, old.from, 0, next.from);
  if (isBox(old) && isBox(next)) {
    const [from, to] = old.attributes;
    const [nextFrom, nextTo] = next.attributes;
    piece(old.from, from, next.from, nextFrom);
    const look = after.text.slice(nextFrom, nextTo);
    if (before.text.slice(from, to) !== look) {
      out.push({ from: start + from, to: start + to, insert: look });
    }
    piece(to, old.to, nextTo, next.to);
  } else {
    piece(old.from, old.to, next.from, next.to);
  }
  piece(old.to, before.text.length, next.to, after.text.length);
  return out;
}
