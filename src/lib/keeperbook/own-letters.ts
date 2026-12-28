/**
 * The letters this window typed into text boxes, told from those of others, and where they lie once somebody removed such a
 * box without having seen them: loose in the page's text, in the place of the line that went.
 */
import { type Line, looseRanges, type Range } from "./format";
import { htmlTokens, plainWords, sanitizeHtml } from "./sanitize";
import type { TextSplice } from "./types";
import { diffTokens } from "./words";

/** The words of a box letter by letter, each with the number of the act that typed it here, `0` for all others. */
export interface OwnLetters {
  readonly letters: readonly string[];
  readonly typed: readonly number[];
}

/** The marks after the words became `now`; `act` is this window's own, `0` for what others did. */
export function typedOn(old: OwnLetters | undefined, now: string, act: number): OwnLetters {
  const before = old ?? { letters: [], typed: [] };
  const letters = htmlTokens(now);
  const typed: number[] = [];
  let next = 0;
  for (const { from, to, insert } of diffTokens(before.letters, letters)) {
    typed.push(...before.typed.slice(next, from), ...insert.map(() => act));
    next = to;
  }
  return { letters, typed: [...typed, ...before.typed.slice(next)] };
}

/** Where `splices` put what stood at `from` to `to`, with all they put in its place or right beside it. */
export function placeAfter(splices: readonly TextSplice[], from: number, to: number): Range {
  let [start, end, moved] = [from, to, 0];
  let [begins, ends] = [false, false];
  for (const splice of splices) {
    if (!begins && splice.to >= from) {
      start = Math.min(from, splice.from) + moved;
      begins = true;
    }
    if (splice.from > to) break;
    moved += splice.insert.length - (splice.to - splice.from);
    if (splice.to >= to) {
      end = splice.to + moved;
      ends = true;
    }
  }
  if (!begins) start = from + moved;
  return [start, ends ? end : to + moved];
}

/** Where in the text after them stands what `splices` put in. */
export function putIn(splices: readonly TextSplice[]): Range[] {
  let moved = 0;
  return splices.flatMap(({ from, to, insert }) => {
    const at = from + moved;
    moved += insert.length - (to - from);
    return insert === "" ? [] : [[at, at + insert.length] as const];
  });
}

export interface Loose {
  readonly html: string;
  /** Where the letters stand, in the page's text, sorted. */
  readonly cuts: readonly Range[];
}

/** What the box had of this window and does not have as `now`; all of it when the box is gone. */
export function lostFrom(own: OwnLetters, now: string | null): OwnLetters {
  if (now === null) return own;
  const typed = own.typed.map(() => 0);
  for (const { from, to } of diffTokens(own.letters, htmlTokens(now))) {
    for (let i = from; i < to; i += 1) typed[i] = own.typed[i];
  }
  return { letters: own.letters, typed };
}

/** Letters that stood side by side and were typed here in act `since` or later; those without a word are left out. */
function runsOf({ letters, typed }: OwnLetters, since: number): string[] {
  const out: string[] = [];
  let run = "";
  for (let i = 0; i <= letters.length; i += 1) {
    if (typed[i] >= since) run += letters[i];
    else {
      if (plainWords(run) !== "") out.push(run);
      run = "";
    }
  }
  return out;
}

/** The loose words of `lines` between `from` and `to`, each with where it begins in the text. */
export function looseIn(
  lines: readonly Line[],
  starts: readonly number[],
  [from, to]: Range,
): { readonly text: string; readonly at: number }[] {
  return lines.flatMap((line, i) => {
    if (starts[i] > to || starts[i] + line.text.length < from) return [];
    return looseRanges(line).flatMap(([low, high]) => {
      const [a, b] = [Math.max(from, starts[i] + low), Math.min(to, starts[i] + high)];
      return a < b ? [{ text: line.text.slice(a - starts[i], b - starts[i]), at: a }] : [];
    });
  });
}

/**
 * The letters typed here last that are among the `loose` ones: as many of the last acts as are there with every run of letters.
 * Whoever removed the box had seen the acts before those. `null` for none. The runs may lie in any order: two that were typed
 * at different places of the box come together in one.
 */
export function ownAmong(
  own: OwnLetters,
  loose: readonly { readonly text: string; readonly at: number }[],
): Loose | null {
  if (loose.length === 0) return null;
  for (const act of [...new Set(own.typed)].sort((a, b) => a - b)) {
    if (act === 0) continue;
    const runs = runsOf(own, act);
    if (runs.length === 0) return null;
    const cuts: Range[] = [];
    // The longest first, or a short one could take its letters out of a longer one.
    for (const run of [...runs].sort((a, b) => b.length - a.length)) {
      const place = loose.flatMap(({ text, at }) => {
        for (let i = text.indexOf(run); i !== -1; i = text.indexOf(run, i + 1)) {
          const [from, to] = [at + i, at + i + run.length];
          if (!cuts.some(([a, b]) => from < b && a < to)) return [[from, to] as const];
        }
        return [];
      })[0];
      if (place === undefined) break;
      cuts.push(place);
    }
    if (cuts.length < runs.length) continue;
    const html = runs.reduce((all, run) =>
      /(?:\s|&nbsp;)$/.test(all) || /^(?:\s|&nbsp;)/.test(run) ? all + run : `${all} ${run}`,
    );
    return { html: sanitizeHtml(html), cuts: cuts.sort((a, b) => a[0] - b[0]) };
  }
  return null;
}

/** The ranges after `splices`; `null` when one of them was touched. */
export function movedAlong(
  ranges: readonly Range[],
  splices: readonly TextSplice[],
): readonly Range[] | null {
  const out: Range[] = [];
  for (const [from, to] of ranges) {
    let moved = 0;
    for (const splice of splices) {
      if (splice.from >= to) break;
      if (splice.to > from || (splice.from > from && splice.from < to)) return null;
      moved += splice.insert.length - (splice.to - splice.from);
    }
    out.push([from + moved, to + moved]);
  }
  return out;
}
