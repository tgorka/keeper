/**
 * What changed between two versions of a page, told in whole lines (KB/AD-2). A comparison letter by letter finds
 * likeness between two different strokes and tells one as an edit of the other; a third person who removes the first
 * then takes letters out of the second. Here every line has an identity of its own and is compared with nothing
 * but itself; letters are compared only inside a text box.
 */
import { type Found, type Husk, type Line, type LineToken, looseTokens, readLines } from "./format";
import type { TextSplice } from "./types";
import { diffTokens, longestRun, type Pair } from "./words";

/** The one thing that stands on a line, whatever loose letters a merge left around it. */
function soleToken(line: Line): LineToken | null {
  return line.tokens.length === 1 ? line.tokens[0] : null;
}

function isBox(token: LineToken | null): token is Found | Husk {
  return token?.t === "husk" || (token?.t === "element" && token.element.type === "text");
}

/** How strongly a line is held on to: a box holds letters of others, a closing line says nothing of its own. */
type Rank = "box" | "named" | "closing";

interface Named {
  readonly rank: Rank;
  /** No name twice in one text. */
  readonly name: string;
  /** For a closing line: the line that opened the band, -1 for none. */
  readonly opened: number;
}

/** A name for each line: a box goes by the id of its line, everything else by what it says. */
function names(lines: readonly Line[], boxes: ReadonlyMap<number, string>): Named[] {
  const times = new Map<string, number>();
  let opened = -1;
  return lines.map((line, i) => {
    const token = soleToken(line);
    let rank: Rank = "named";
    let name = line.text;
    const box = boxes.get(i);
    if (box !== undefined) {
      rank = "box";
      name = box;
    } else if (token?.t === "close" || line.text.trim() === "") {
      rank = "closing";
      name = `${token?.t ?? "blank"} ${opened}`;
    } else if (token !== null) {
      name = line.text.slice(token.from, token.to);
    }
    const mine = opened;
    if (line.tokens.some((it) => it.t === "open")) opened = i;
    const time = times.get(name) ?? 0;
    times.set(name, time + 1);
    return { rank, name: `${time} ${name}`, opened: mine };
  });
}

/**
 * Names for the lines of text boxes, the same name for the same box in both texts. Where one id stands on several lines, a
 * line is first itself, then the one with the same look and revision, and only then the next in order: the first of
 * two may be gone, and the second is not the first because of that.
 */
function boxNames(old: readonly Line[], next: readonly Line[]) {
  const placesOf = (lines: readonly Line[]) => {
    const places = new Map<string, number[]>();
    lines.forEach((line, i) => {
      const token = soleToken(line);
      if (!isBox(token)) return;
      const known = places.get(token.lineId);
      if (known === undefined) places.set(token.lineId, [i]);
      else known.push(i);
    });
    return places;
  };
  const [oldPlaces, nextPlaces] = [placesOf(old), placesOf(next)];
  const [oldNames, nextNames] = [new Map<number, string>(), new Map<number, string>()];
  const look = (line: Line) => {
    const token = soleToken(line);
    return isBox(token) ? line.text.slice(...token.attributes) : "";
  };
  for (const [id, places] of oldPlaces) {
    let left = places;
    let there = nextPlaces.get(id) ?? [];
    const join = (key: (line: Line) => string) => {
      const waiting = new Map<string, number[]>();
      for (const k of there) {
        const same = waiting.get(key(next[k]));
        if (same === undefined) waiting.set(key(next[k]), [k]);
        else same.push(k);
      }
      for (const all of waiting.values()) all.reverse();
      const taken = new Set<number>();
      left = left.filter((i) => {
        const k = waiting.get(key(old[i]))?.pop();
        if (k === undefined) return true;
        taken.add(k);
        oldNames.set(i, `box ${id} ${i}`);
        nextNames.set(k, `box ${id} ${i}`);
        return false;
      });
      there = there.filter((k) => !taken.has(k));
    };
    if (left.length > 1 || there.length > 1) {
      join((line) => line.text);
      join(look);
    }
    join(() => "");
    for (const i of left) oldNames.set(i, `box ${id} gone ${i}`);
  }
  for (const [id, places] of nextPlaces) {
    for (const k of places) if (!nextNames.has(k)) nextNames.set(k, `box ${id} new ${k}`);
  }
  return { oldNames, nextNames };
}

/**
 * Which line became which. Boxes are found first: their lines never change places, while a band that was closed and
 * brought back may stand on the other side of one. Then everything with a name in between. At last closing lines, each
 * only with that of the same band: who takes a band out takes its end out, or a new band would be left without one.
 */
function pairs(old: readonly Line[], next: readonly Line[]): Pair[] {
  const { oldNames: oldBoxes, nextNames: nextBoxes } = boxNames(old, next);
  const [oldNames, nextNames] = [names(old, oldBoxes), names(next, nextBoxes)];
  let known: Pair[] = [];
  for (const rank of ["box", "named", "closing"] as const) {
    const became = new Map(known);
    const out: Pair[] = [];
    let i = 0;
    let k = 0;
    for (const end of [...known, [old.length, next.length] as const]) {
      const mine: [string, number][] = [];
      const theirs = new Map<string, number>();
      for (; i < end[0]; i += 1) {
        const { rank: own, name, opened } = oldNames[i];
        if (own !== rank) continue;
        if (rank !== "closing") mine.push([name, i]);
        else if (opened < 0) mine.push([name, i]);
        else if (became.has(opened)) {
          mine.push([name.replace(/-?\d+$/, `${became.get(opened)}`), i]);
        }
      }
      for (; k < end[1]; k += 1) if (nextNames[k].rank === rank) theirs.set(nextNames[k].name, k);
      // One by one here and below: a list of a hundred thousand is too long for the arguments of one call.
      for (const pair of longestRun(mine, theirs)) out.push(pair);
      if (end[0] < old.length || end[1] < next.length) out.push(end);
      i = end[0] + 1;
      k = end[1] + 1;
    }
    known = out;
  }
  return known;
}

/**
 * More splices than any page of keeper's can need: one of 512 KiB has fewer bands and elements. A text that is made to
 * have more gets neighbours told as one.
 */
const MAX_SPLICES = 10_000;

function bounded(splices: TextSplice[], before: string): TextSplice[] {
  if (splices.length <= MAX_SPLICES) return splices;
  const together = Math.ceil(splices.length / MAX_SPLICES);
  const out: TextSplice[] = [];
  for (let i = 0; i < splices.length; i += together) {
    const group = splices.slice(i, i + together);
    let insert = "";
    let at = group[0].from;
    for (const splice of group) {
      insert += before.slice(at, splice.from) + splice.insert;
      at = splice.to;
    }
    out.push({ from: group[0].from, to: at, insert });
  }
  return out;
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
    if (old[i].text !== next[k].text) {
      for (const splice of withinLine(at, old[i], next[k])) out.push(splice);
    }
    at += old[i].text.length;
    oldLine = i + 1;
    nextLine = k + 1;
  }
  return bounded(out, before);
}

/** Changes inside one line: the loose letters around the element, a box's attributes as one piece, its words. */
function withinLine(start: number, before: Line, after: Line): TextSplice[] {
  const old = soleToken(before);
  const next = soleToken(after);
  const out: TextSplice[] = [];
  const piece = (from: number, to: number, nextFrom: number, nextTo: number) => {
    const letters = looseTokens(before.text.slice(from, to));
    const offsets = [start + from];
    for (const letter of letters) offsets.push(offsets[offsets.length - 1] + letter.length);
    for (const edit of diffTokens(letters, looseTokens(after.text.slice(nextFrom, nextTo)))) {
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
