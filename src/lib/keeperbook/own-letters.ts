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

const SPACELESS_CHAR =
  /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Thai}\p{Script=Lao}\p{Script=Khmer}\p{Script=Myanmar}]/u;

/** A letter, digit, or combining mark of a script that separates words by spaces. */
export const isSpacedWord = (ch: string): boolean =>
  ch !== "" && /[\p{L}\p{N}\p{M}]/u.test(ch) && !SPACELESS_CHAR.test(ch);

/** Whether `html` is a short (`<= 2` visible characters) run in a spaced script. */
export function isShortSpaced(html: string): boolean {
  const plain = plainWords(html);
  return plain !== "" && !SPACELESS_CHAR.test(plain) && plain.length <= 2;
}

/** Character offsets that fall on `htmlTokens(text)` boundaries (never inside a tag, entity, or surrogate pair). */
export function tokenBoundaries(text: string): ReadonlySet<number> {
  const out = new Set<number>([0]);
  let at = 0;
  for (const tok of htmlTokens(text)) {
    at += tok.length;
    out.add(at);
  }
  return out;
}

function charAt(text: string, at: number): string {
  if (at >= text.length) return "";
  const high = text.charCodeAt(at);
  if (high >= 0xd800 && high <= 0xdbff && at + 1 < text.length) {
    const low = text.charCodeAt(at + 1);
    if (low >= 0xdc00 && low <= 0xdfff) return text.slice(at, at + 2);
  }
  return text[at];
}

function charBefore(text: string, at: number): string {
  if (at <= 0) return "";
  const low = text.charCodeAt(at - 1);
  if (low >= 0xdc00 && low <= 0xdfff && at >= 2) {
    const high = text.charCodeAt(at - 2);
    if (high >= 0xd800 && high <= 0xdbff) return text.slice(at - 2, at);
  }
  return text[at - 1];
}

const BLOCK_TAG = /<(?:br|\/?ul|\/?ol|\/?li|\/?div|\/?p)\b[^<>]*>/gi;

/** Strips inline tags while turning line breaks and block/list tags into spaces so words across them stay separated. */
const visibleText = (html: string): string => html.replace(BLOCK_TAG, " ").replace(/<[^<>]*>/g, "");

function firstEdgeChar(html: string): string {
  const s = visibleText(html);
  return s === "" ? "" : charAt(s, 0);
}

function lastEdgeChar(html: string): string {
  const s = visibleText(html);
  return s === "" ? "" : charBefore(s, s.length);
}

/** Whether cutting `from..to` out of `text` would tear a spaced-script word on either side. */
export function splitsSpacedWord(text: string, from: number, to: number): boolean {
  const cut = text.slice(from, to);
  const left =
    from > 0 && isSpacedWord(lastEdgeChar(text.slice(0, from))) && isSpacedWord(firstEdgeChar(cut));
  const right =
    to < text.length &&
    isSpacedWord(lastEdgeChar(cut)) &&
    isSpacedWord(firstEdgeChar(text.slice(to)));
  return left || right;
}

/** Whether everything in `text` outside `blocks` is whitespace (such as a trailing line break). */
export function coversSegment(text: string, blocks: readonly Range[]): boolean {
  if (blocks.length === 0) return false;
  if (text.slice(0, blocks[0][0]).trim() !== "") return false;
  for (let i = 0; i + 1 < blocks.length; i += 1) {
    if (text.slice(blocks[i][1], blocks[i + 1][0]).trim() !== "") return false;
  }
  return text.slice(blocks[blocks.length - 1][1]).trim() === "";
}

/** The marks after the words became `now`; `act` is this window's own, `0` for what others did. */
export function typedOn(old: OwnLetters | undefined, now: string, act: number): OwnLetters {
  const before = old ?? { letters: [], typed: [] };
  const letters = htmlTokens(now);
  const typed: number[] = [];
  let next = 0;
  for (const { from, to, insert } of diffTokens(before.letters, letters)) {
    // One by one: a very long box has more letters than a call takes arguments.
    for (let i = next; i < from; i += 1) typed.push(before.typed[i]);
    for (let i = 0; i < insert.length; i += 1) typed.push(act);
    next = to;
  }
  return { letters, typed: [...typed, ...before.typed.slice(next)] };
}

/**
 * The marks after `old` became `now` by reversing an act whose own-marks before it were `beforeOwn` and whose
 * words after it were `actAfter`: own letters restored by undo/redo keep own-ness, others stay `0`.
 */
export function restoredOn(
  old: OwnLetters | undefined,
  now: string,
  beforeOwn: OwnLetters | undefined,
  actAfter: string | null,
  act: number,
): OwnLetters {
  if (beforeOwn === undefined) return typedOn(old, now, 0);
  const letters = htmlTokens(now);
  if (old === undefined || actAfter === null) {
    const typed = letters.map(() => 0);
    if (
      letters.length === beforeOwn.letters.length &&
      letters.every((tok, i) => tok === beforeOwn.letters[i])
    ) {
      for (let i = 0; i < typed.length; i += 1) if (beforeOwn.typed[i] > 0) typed[i] = act;
    }
    return { letters, typed };
  }
  const expected: { readonly token: string; readonly mine: boolean }[] = [];
  let shift = 0;
  for (const edit of diffTokens(htmlTokens(actAfter), beforeOwn.letters)) {
    const start = shift + edit.from;
    for (let i = 0; i < edit.insert.length; i += 1) {
      expected.push({ token: edit.insert[i], mine: beforeOwn.typed[start + i] > 0 });
    }
    shift += edit.insert.length - (edit.to - edit.from);
  }
  const edits = diffTokens(old.letters, letters);
  const inserted = edits.flatMap(({ insert }) => insert);
  if (
    inserted.length !== expected.length ||
    !inserted.every((tok, i) => tok === expected[i].token)
  ) {
    return typedOn(old, now, 0);
  }
  const typed: number[] = [];
  let next = 0;
  let k = 0;
  for (const { from, to, insert } of edits) {
    for (let i = next; i < from; i += 1) typed.push(old.typed[i]);
    for (let i = 0; i < insert.length; i += 1) {
      typed.push(expected[k].mine ? act : 0);
      k += 1;
    }
    next = to;
  }
  return { letters, typed: [...typed, ...old.typed.slice(next)] };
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

/** Character range of `band` in `lines` (from its opening `<section>` to its closing tag or next band). */
export function bandRange(
  lines: readonly Line[],
  starts: readonly number[],
  band: string,
): Range | null {
  let from = -1;
  for (let i = 0; i < lines.length; i += 1) {
    for (const token of lines[i].tokens) {
      if (from < 0) {
        if (token.t === "open" && token.value === band) from = starts[i] + token.from;
        continue;
      }
      if (token.t === "close") return [from, starts[i] + token.to];
      if (token.t === "open" || token.t === "end") return [from, starts[i] + token.from];
    }
  }
  return from < 0 ? null : [from, starts[lines.length]];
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

interface OwnRun {
  readonly text: string;
  readonly midWordTail: boolean;
  readonly shortSpaced: boolean;
  /** Mid-word tail in the box or short (`<= 2`) in a spaced script: only matches a whole loose segment. */
  readonly restricted: boolean;
}

/** Letters that stood side by side and were typed here in act `since` or later; those without a word are left out. */
function runsOf({ letters, typed }: OwnLetters, since: number): OwnRun[] {
  const out: OwnRun[] = [];
  let start = -1;
  for (let i = 0; i <= letters.length; i += 1) {
    if (i < letters.length && typed[i] >= since) {
      if (start < 0) start = i;
    } else if (start >= 0) {
      const text = letters.slice(start, i).join("");
      const plain = plainWords(text);
      if (plain !== "") {
        const before = lastEdgeChar(letters.slice(0, start).join(""));
        const midWordTail = isSpacedWord(before) && isSpacedWord(firstEdgeChar(text));
        const shortSpaced = !SPACELESS_CHAR.test(plain) && plain.length <= 2;
        out.push({ text, midWordTail, shortSpaced, restricted: midWordTail || shortSpaced });
      }
      start = -1;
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

function tagBalance(html: string): { readonly open: string[]; readonly close: string[] } {
  const open: string[] = [];
  const close: string[] = [];
  for (const tok of htmlTokens(html)) {
    const m = /^<(\/?)(b|i|u|s|mark|code)>$/i.exec(tok);
    if (m === null) continue;
    const name = m[2].toLowerCase();
    if (m[1] === "") open.push(name);
    else if (open.length > 0 && open[open.length - 1] === name) open.pop();
    else close.push(name);
  }
  return { open, close };
}

/**
 * Expands `from..to` in `text` to pull in matching inline tags (`<b>`, `<i>`, …) that balance an unmatched tag
 * inside the cut or tightly wrap only this cut, so no dangling inline tag is left in `<section>` or lost.
 */
function expandTags(
  text: string,
  from: number,
  to: number,
  blocked: (a: number, b: number) => boolean,
): Range {
  let [a, b] = [from, to];
  for (;;) {
    const { open, close } = tagBalance(text.slice(a, b));
    if (close.length > 0) {
      const m = new RegExp(`<${close[0]}>$`, "i").exec(text.slice(0, a));
      if (m !== null && !blocked(a - m[0].length, a)) {
        a -= m[0].length;
        continue;
      }
    }
    if (open.length > 0) {
      const name = open[open.length - 1];
      const m = new RegExp(`^</${name}>`, "i").exec(text.slice(b));
      if (m !== null && !blocked(b, b + m[0].length)) {
        b += m[0].length;
        continue;
      }
    }
    const left = /<(b|i|u|s|mark|code)>$/i.exec(text.slice(0, a));
    if (left !== null) {
      const right = new RegExp(`^</${left[1]}>`, "i").exec(text.slice(b));
      if (right !== null && !blocked(a - left[0].length, a) && !blocked(b, b + right[0].length)) {
        a -= left[0].length;
        b += right[0].length;
        continue;
      }
    }
    return [a, b];
  }
}

/** Merges overlapping or touching ranges into sorted disjoint ranges. */
export function coalesce(ranges: readonly Range[]): Range[] {
  if (ranges.length === 0) return [];
  const sorted = [...ranges].sort((a, b) => a[0] - b[0]);
  const out: [number, number][] = [[sorted[0][0], sorted[0][1]]];
  for (let i = 1; i < sorted.length; i += 1) {
    const last = out[out.length - 1];
    if (sorted[i][0] <= last[1]) last[1] = Math.max(last[1], sorted[i][1]);
    else out.push([sorted[i][0], sorted[i][1]]);
  }
  return out;
}

interface LooseWithBounds {
  readonly text: string;
  readonly at: number;
  readonly boundaries: ReadonlySet<number>;
}

function hasTokenMatch(seg: LooseWithBounds, needle: string): boolean {
  for (let i = seg.text.indexOf(needle); i !== -1; i = seg.text.indexOf(needle, i + 1)) {
    if (seg.boundaries.has(i) && seg.boundaries.has(i + needle.length)) return true;
  }
  return false;
}

interface Placed {
  readonly segIndex: number;
  readonly from: number;
  readonly to: number;
  readonly run: OwnRun;
  readonly index: number;
}

function placeRuns(runs: readonly OwnRun[], loose: readonly LooseWithBounds[]): Loose | null {
  const placed: Placed[] = [];
  // Longest first, or a short run could take its letters out of a longer one.
  const order = runs
    .map((run, index) => ({ run, index }))
    .sort((a, b) => b.run.text.length - a.run.text.length);
  for (const { run, index } of order) {
    let chosen: Placed | null = null;
    let fallback: Placed | null = null;
    for (let s = 0; s < loose.length && chosen === null; s += 1) {
      const { text, boundaries } = loose[s];
      const blocked = (x: number, y: number) =>
        placed.some((p) => p.segIndex === s && x < p.to && p.from < y);
      for (let i = text.indexOf(run.text); i !== -1; i = text.indexOf(run.text, i + 1)) {
        const end = i + run.text.length;
        if (!boundaries.has(i) || !boundaries.has(end) || blocked(i, end)) continue;
        const [a, b] = expandTags(text, i, end, blocked);
        const candidate: Placed = { segIndex: s, from: a, to: b, run, index };
        const whole =
          coversSegment(text, [[a, b]]) &&
          (!run.midWordTail || !/[ \t\u00a0]/.test(text.slice(0, a)));
        if (!splitsSpacedWord(text, a, b) && (!run.restricted || whole)) {
          chosen = candidate;
          break;
        }
        fallback ??= candidate;
      }
    }
    const pick = chosen ?? fallback;
    if (pick === null) return null;
    placed.push(pick);
  }
  // Check coalesced cuts per segment: never tear a remaining spaced word, and short/mid-word runs must cover the segment.
  const bySeg = new Map<number, Placed[]>();
  for (const one of placed) {
    const list = bySeg.get(one.segIndex);
    if (list === undefined) bySeg.set(one.segIndex, [one]);
    else list.push(one);
  }
  for (const [s, items] of bySeg) {
    const { text } = loose[s];
    const blocks = coalesce(items.map(({ from, to }) => [from, to] as const));
    if (blocks.some(([a, b]) => splitsSpacedWord(text, a, b))) return null;
    if (items.some(({ run }) => run.restricted)) {
      if (blocks.length !== 1 || !coversSegment(text, blocks)) return null;
      if (
        items.some((item) => item.run.midWordTail && item.from === blocks[0][0]) &&
        /[ \t\u00a0]/.test(text.slice(0, blocks[0][0]))
      ) {
        return null;
      }
    }
  }
  const ordered = [...placed].sort((a, b) => a.index - b.index);
  const html = ordered
    .map(({ segIndex, from, to }) => loose[segIndex].text.slice(from, to))
    .reduce((all, run) =>
      /(?:\s|&nbsp;)$/.test(all) || /^(?:\s|&nbsp;)/.test(run) ? all + run : `${all} ${run}`,
    );
  const cuts = coalesce(
    placed.map(({ segIndex, from, to }) => [loose[segIndex].at + from, loose[segIndex].at + to]),
  );
  return { html: sanitizeHtml(html), cuts };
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
  let lastWordAct = 0;
  for (let i = 0; i < own.letters.length; i += 1) {
    if (own.typed[i] > lastWordAct && plainWords(own.letters[i]) !== "") {
      lastWordAct = own.typed[i];
    }
  }
  if (lastWordAct === 0) return null;
  const acts = [...new Set(own.typed)]
    .filter((act) => act > 0 && act <= lastWordAct)
    .sort((a, b) => a - b);
  if (acts.length === 0) return null;

  const segments: LooseWithBounds[] = loose.map((seg) => ({
    ...seg,
    boundaries: tokenBoundaries(seg.text),
  }));
  const totalLoose = segments.reduce((sum, { text }) => sum + text.length, 0);
  const minTrimmedLoose = segments.reduce(
    (least, { text }) => Math.min(least, visibleText(text).trim().length),
    Number.POSITIVE_INFINITY,
  );

  const canFit = (since: number): boolean => {
    const runs = runsOf(own, since);
    if (runs.length === 0) return false;
    let len = 0;
    for (const { text } of runs) {
      len += text.length;
      if (len > totalLoose) return false;
      if (!segments.some((seg) => hasTokenMatch(seg, text))) return false;
    }
    return true;
  };

  let low = 0;
  let high = acts.length;
  while (low < high) {
    const mid = (low + high) >> 1;
    if (canFit(acts[mid])) high = mid;
    else low = mid + 1;
  }

  for (let k = low; k < acts.length; k += 1) {
    const runs = runsOf(own, acts[k]);
    const found = placeRuns(runs, segments);
    if (found !== null) return found;
    if (runs.length === 1 && runs[0].restricted) {
      const visible = visibleText(runs[0].text).trim();
      const cannotUnrestrict = runs[0].shortSpaced || [...visible].every(isSpacedWord);
      if (cannotUnrestrict && visible.length < minTrimmedLoose) break;
    }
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
