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

type Pair = readonly [old: number, next: number];

/** How strongly a line is held on to: a box holds letters of others, a closing line says nothing of its own. */
type Rank = "box" | "named" | "closing";

/** A name for each line, no name twice: a box goes by the id of its line, everything else by what it says. */
function names(lines: readonly Line[]): { readonly rank: Rank; readonly name: string }[] {
  const times = new Map<string, number>();
  return lines.map((line) => {
    const token = soleToken(line);
    let rank: Rank = "named";
    let name = line.text;
    if (isBox(token)) {
      rank = "box";
      name = `box ${token.lineId}`;
    } else if (token?.t === "close" || line.text.trim() === "") {
      rank = "closing";
    } else if (token !== null) {
      name = line.text.slice(token.from, token.to);
    }
    const time = times.get(name) ?? 0;
    times.set(name, time + 1);
    return { rank, name: `${time} ${name}` };
  });
}

/** The longest run of lines that stand in both parts in the same order. */
function longestRun(
  old: readonly (readonly [name: string, line: number])[],
  next: ReadonlyMap<string, number>,
): Pair[] {
  /** For each length the pair with which the best run of that length ends, and what comes before it. */
  const ends: { readonly pair: Pair; readonly before: number }[] = [];
  const best: number[] = [];
  for (const [name, i] of old) {
    const place = next.get(name);
    if (place === undefined) continue;
    let low = 0;
    let high = best.length;
    while (low < high) {
      const mid = (low + high) >> 1;
      if (ends[best[mid]].pair[1] < place) low = mid + 1;
      else high = mid;
    }
    ends.push({ pair: [i, place], before: low === 0 ? -1 : best[low - 1] });
    best[low] = ends.length - 1;
  }
  const out: Pair[] = [];
  for (let at = best[best.length - 1] ?? -1; at >= 0; at = ends[at].before) out.push(ends[at].pair);
  return out.reverse();
}

/**
 * Which line became which. Boxes are found first: their lines never change places, while a band that was closed and
 * brought back may stand on the other side of one. Then everything with a name in between, and at last closing lines,
 * from the top down.
 */
function pairs(old: readonly Line[], next: readonly Line[]): Pair[] {
  const oldNames = names(old);
  const nextNames = names(next);
  let known: Pair[] = [];
  for (const rank of ["box", "named", "closing"] as const) {
    const out: Pair[] = [];
    let i = 0;
    let k = 0;
    for (const end of [...known, [old.length, next.length] as const]) {
      const mine: [string, number][] = [];
      const theirs = new Map<string, number>();
      let closings = 0;
      for (; i < end[0]; i += 1) {
        if (oldNames[i].rank !== rank) continue;
        mine.push([rank === "closing" ? `${closings}` : oldNames[i].name, i]);
        closings += 1;
      }
      closings = 0;
      for (; k < end[1]; k += 1) {
        if (nextNames[k].rank !== rank) continue;
        theirs.set(rank === "closing" ? `${closings}` : nextNames[k].name, k);
        closings += 1;
      }
      out.push(...longestRun(mine, theirs));
      if (end[0] < old.length || end[1] < next.length) out.push(end);
      i = end[0] + 1;
      k = end[1] + 1;
    }
    known = out;
  }
  return known;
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
  for (const [i, k] of [...pairs(old, next), [old.length, next.length] as const]) {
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
