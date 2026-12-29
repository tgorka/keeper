/**
 * What a person did to a page, element by element, so that it can be done again over any other text of
 * it (KB/AD-2, KB/AD-9): the file somebody else wrote meanwhile, the live text, a page found after a crash. An act
 * names what it changed by the page's own identity (`format.ts`), with the element before and after; nothing here compares
 * two texts, so what an act did not touch stays letter for letter as it is there.
 *
 * Doing an act twice does it once: an element that is there is not added again, words that are there are not typed
 * again. That is what makes it safe to send what may have arrived already.
 */
import {
  assemble,
  looseRanges,
  type Range,
  readLine,
  readLines,
  withRev,
  writeElement,
} from "./format";
import {
  type OpContext,
  opSplices,
  type PageState,
  patch,
  restoreBands,
  sameContent,
  samePlace,
} from "./ops";
import {
  coalesce,
  coversSegment,
  isShortSpaced,
  splitsSpacedWord,
  tokenBoundaries,
} from "./own-letters";
import { newElementId } from "./page-model";
import { htmlTokens, sanitizeHtml } from "./sanitize";
import type { PageDoc, PageElement, PageMeta, PageOp, TextSplice } from "./types";
import { carryOver, diffTokens, type TokenEdit } from "./words";

/** An element as it stood: its line and the band that held it. */
export interface Stood {
  readonly band: string;
  readonly line: string;
  /** How many rows stood above that band: where the element goes when nobody is left who knew the band. */
  readonly row?: number;
}

/** What went from a page while it was watched: the revision of each when it was there last, by id. */
export type Erased = Readonly<Record<string, number>>;

export interface PageAct {
  readonly elements: readonly {
    readonly id: string;
    readonly before: Stood | null;
    readonly after: Stood | null;
  }[];
  /** Set when rows came or went: which, and all rows as they stood after. */
  readonly rows?: {
    readonly added: readonly string[];
    readonly removed: readonly string[];
    readonly order: readonly string[];
  };
  readonly meta?: { readonly before: PageMeta; readonly after: PageMeta };
  /** Letters that lay loose in the text and went from there into the box this act adds. */
  readonly moved?: readonly string[];
  /** Boxes that went while this window typed in them, whose unseen letters this act moved. */
  readonly movedFrom?: readonly string[];
}

/** How the elements of a page stand; it counts its rows only when it is asked for one. */
function standing({ bands, elements }: PageDoc): (id: string) => Stood | null {
  let rows: Map<string, number> | null = null;
  return (id) => {
    const element = elements.get(id);
    if (element === undefined) return null;
    rows ??= new Map(bands.map((band, at) => [band.id, at]));
    return { band: element.band, line: writeElement(element), row: rows.get(element.band) };
  };
}

/** What turned `before` into `after`; `touched` are the only elements that can differ, when known. */
export function actBetween(
  before: PageDoc,
  after: PageDoc,
  touched: Iterable<string> | null,
  moved?: readonly string[],
  movedFrom?: readonly string[],
): PageAct {
  const elements = [];
  const [stoodBefore, standsAfter] = [standing(before), standing(after)];
  for (const id of new Set(touched ?? [...before.elements.keys(), ...after.elements.keys()])) {
    const [was, is] = [before.elements.get(id), after.elements.get(id)];
    if (was === is) continue;
    const [old, now] = [stoodBefore(id), standsAfter(id)];
    if (old === null || now === null || old.band !== now.band || old.line !== now.line) {
      elements.push({ id, before: old, after: now });
    }
  }
  const act: { -readonly [K in keyof PageAct]: PageAct[K] } = { elements };
  if (before.bands !== after.bands) {
    const [old, now] = [before, after].map((doc) => new Set(doc.bands.map(({ id }) => id)));
    act.rows = {
      added: [...now].filter((id) => !old.has(id)),
      removed: [...old].filter((id) => !now.has(id)),
      order: [...now],
    };
  }
  if (before.meta !== after.meta) act.meta = { before: before.meta, after: after.meta };
  if (moved !== undefined) act.moved = moved;
  if (movedFrom !== undefined && movedFrom.length > 0) act.movedFrom = movedFrom;
  return act;
}

/** The revision of the element on a line. */
export function revisionOf(line: string): number {
  const token = readLine(line).tokens.find((one) => one.t === "element");
  return token?.t === "element" ? token.rev : 0;
}

/** The element of a line that was written down, in the band it stood in. */
function read(kept: Stood | null): PageElement | null {
  if (kept === null) return null;
  const token = readLine(kept.line).tokens.find((one) => one.t === "element");
  return token === undefined ? null : ofBand(token.element, kept.band);
}

function ofBand(element: PageElement, band: string): PageElement {
  const next = withRev(element, element.rev);
  return Object.assign(next, { band });
}

const SPACE = /^(?:\s|&nbsp;)$/;

/** What stands by itself behind a word or before it: a full stop somebody puts there makes no other word of it. */
const MARK = /^[.,;:!?…()[\]"„“”«»]$/;

/** Tokens put together to whole words, each with the space before it; the first one is given one ({@link fromWords}). */
function wordTokens(html: string): string[] {
  const words: string[] = [];
  let open = false;
  for (const token of htmlTokens(` ${html}`)) {
    const tag = token.startsWith("<");
    const mark = MARK.test(token);
    // The space before a mark is the mark's.
    const bare = open && SPACE.test(words[words.length - 1]);
    if (tag || SPACE.test(token) || !open || (mark && !bare)) words.push(token);
    else words[words.length - 1] += token;
    open = !tag && !mark;
  }
  return words;
}

/** The text of such words. */
const fromWords = (words: readonly string[]): string => words.join("").replace(/^ /, "");

/** How often each word stands in `words`, whatever space is before it. */
function counted(words: readonly string[]): Map<string, number> {
  const all = new Map<string, number>();
  for (const word of words.map((one) => one.trim())) all.set(word, (all.get(word) ?? 0) + 1);
  return all;
}

/** Those of `added` that `there` does not have beyond what it had `before`; each that it has counts once. */
function missingOf(
  added: readonly string[],
  before: ReadonlyMap<string, number>,
  there: Map<string, number>,
): string[] {
  return added.filter((one) => {
    const word = one.trim();
    const left = there.get(word) ?? 0;
    if (word === "" || word.startsWith("<") || left <= (before.get(word) ?? 0)) return true;
    there.set(word, left - 1);
    return false;
  });
}

/**
 * What was changed from `was` to `wanted`, done on `theirs`: by whole words, so that a new word never lands inside a
 * neighbour that begins alike; letter by letter where both changed the same word.
 */
function carryWords(was: string, wanted: string, theirs: string): string {
  const words = [was, wanted, theirs].map(wordTokens);
  const changed = (other: readonly string[]) => diffTokens(words[0], other);
  const both = changed(words[1]).some((mine) =>
    // A new word changes none, whatever became of those around it.
    changed(words[2]).some(
      (one) => mine.from < mine.to && one.from < mine.to && mine.from < one.to,
    ),
  );
  if (!both) return fromWords(carryOver(words[0], words[1], words[2]));
  const [base, mine, there] = [was, wanted, theirs].map(htmlTokens);
  return carryOver(base, mine, there).join("");
}

interface Span {
  readonly word: string;
  readonly from: number;
  readonly to: number;
}

/** The words of some letters, and where among them each stands. */
function spansOf(letters: readonly string[]): Span[] {
  // The space the first one is given is not among them.
  let end = -1;
  return wordTokens(letters.join("")).map((word) => {
    const from = Math.max(0, end);
    end += htmlTokens(word).length;
    return { word, from, to: end };
  });
}

/** One act on a box's words, as letters. */
interface Typed {
  readonly before: readonly string[];
  readonly after: readonly string[];
}

/**
 * How many of one writer's acts on a box's words arrived in `now`. Letters have no revision, but they arrive in the order they
 * were typed, so `now` is the box as it stood after one of these acts, with what others changed since: the state nearest to
 * it. One that holds a word of this writer which `now` lacks does not count, however near: others wrote what is alike.
 * What somebody else took out of such a word, or wrote into it, before the file had it, is not told from a word that never
 * came: that one is written once more, since keeping goes before losing.
 */
function arrivedWords(
  acts: readonly Typed[],
  now: readonly string[],
  /** Letters that came to the place the box had stood in: they are part of its words, wherever they were typed. */
  strayed: string,
): number {
  const since = diffTokens(acts[0].before, now);
  const gone = taken(since, () => true);
  let best = { acts: 0, far: length(since) };
  /** Which letters of the present state are this writer's, which of them strayed, and which came from others since. */
  let own: ("mine" | "strayed" | "others" | null)[] = [];
  let state: readonly string[] = acts[0].before;
  const theirs = wordTokens(now.join(""));
  const go = (next: readonly string[], whose: (letters: readonly string[]) => (typeof own)[0]) => {
    const [was, is] = [spansOf(state), spansOf(next)];
    const flags: typeof own = [];
    const keep = (at: number, to: number) => {
      for (; at < to; at += 1) flags.push(own[at] ?? null);
    };
    const put = (letters: readonly string[]) => {
      if (letters.length === 0) return;
      const mark = whose(letters);
      for (const _ of letters) flags.push(mark);
    };
    const same = (before: Span, after: Span) => {
      // The first word of a box has no space before it, and gets one when another comes there.
      const more = after.to - after.from - (before.to - before.from);
      if (more > 0) put(next.slice(after.from, after.from + more));
      keep(before.from + Math.max(0, -more), before.to);
    };
    let [at, there] = [0, 0];
    const words = (spans: readonly Span[]) => spans.map(({ word }) => word);
    // By whole words first, or a new one takes the letters it begins with from the next: `the` before `then`.
    for (const { from, to, insert } of diffTokens(words(was), words(is))) {
      for (; at < from; at += 1, there += 1) same(was[at], is[there]);
      const place = { from: is[there]?.from ?? next.length, to: is[there + insert.length - 1]?.to };
      const added = insert.length === 0 ? [] : next.slice(place.from, place.to);
      const start = was[from]?.from ?? state.length;
      let letter = start;
      const old = from === to ? [] : state.slice(start, was[to - 1].to);
      for (const edit of old.length === 0 ? [] : diffTokens(old, added)) {
        keep(letter, start + edit.from);
        letter = start + edit.to;
        put(edit.insert);
      }
      if (old.length === 0) put(added);
      else keep(letter, start + old.length);
      at = to;
      there += insert.length;
    }
    for (; at < was.length; at += 1, there += 1) same(was[at], is[there]);
    [own, state] = [flags, next];
  };
  /**
   * The box and the state without the words that are all this writer's, wherever they stand; `null` where the box lacks a
   * letter of theirs. A word that is all theirs has to
   * be there in one piece; letters put into a word that was there are looked for within it, since others may write in the
   * same one. A whole word is looked for in all that is new in the box: when its lines are brought together after a move it
   * may stand at another place than it was written at.
   */
  const rest = (after: readonly string[]) => {
    // Without what strayed, as the box is without it at its place.
    const kept = after.filter((_, at) => own[at] !== "strayed");
    const whose = own.filter((flag) => flag !== "strayed");
    const flags = whose.map((flag) => flag === "mine");
    const letters = spansOf(kept);
    const words = letters.map(({ word }) => word);
    const isWhole = letters.map(({ from, to }) => {
      const text = kept.slice(from, to);
      const isWord = text.some((one) => !SPACE.test(one));
      return isWord && text.every((one, i) => flags[from + i] || SPACE.test(one));
    });
    const fresh: string[] = [];
    const astray: string[] = [];
    for (const { from, to, insert } of diffTokens(words, theirs)) {
      const left = [...insert];
      let [part, mine]: [string[], boolean[]] = [[], []];
      for (let at = from; at < to; at += 1) {
        if (isWhole[at]) {
          if (!takeWord(words[at], left)) astray.push(words[at]);
          continue;
        }
        part = part.concat(kept.slice(letters[at].from, letters[at].to));
        mine = mine.concat(flags.slice(letters[at].from, letters[at].to));
      }
      const cut = (edit: TokenEdit) => mine.slice(edit.from, edit.to).includes(true);
      if (mine.includes(true) && diffTokens(part, htmlTokens(insert.join(""))).some(cut)) {
        return null;
      }
      fresh.push(...left);
    }
    // A short word is written by anybody anywhere.
    const telling = (word: string) => word.trim().length > 2 || isSpaceless(word);
    if (!astray.every((word) => telling(word) && takeWord(word, fresh))) return null;
    const box = [...theirs];
    words.forEach((word, at) => {
      if (isWhole[at]) takeWord(word, box);
    });
    // The first word has its space in the box, and what a word leaves behind is its own.
    const [state, old]: [string[], boolean[]] = [[" "], [false]];
    letters.forEach(({ from, to }, word) => {
      for (let at = from; at < to; at += 1) {
        if (isWhole[word] && !SPACE.test(kept[at])) continue;
        state.push(kept[at]);
        old.push(whose[at] === null);
      }
    });
    return { box: htmlTokens(box.join("")), state, old };
  };
  /** Letters that strayed and are not among this writer's now: what they took back again may be typed once more. */
  const leftOver = () => {
    let left = strayed;
    state.forEach((letter, at) => {
      if (own[at] === "strayed") left = left.replace(letter, () => "");
    });
    return left;
  };
  acts.forEach(({ before, after }, index) => {
    // What others wrote between two of the acts.
    if (index > 0) go(before, () => "others");
    const [flags, from] = [own, state];
    go(after, () => "mine");
    let found = rest(after);
    if (found === null && strayed !== "") {
      [own, state] = [flags, from];
      let left = leftOver();
      go(after, (letters) => {
        const typed = letters.join("");
        if (!left.includes(typed)) return "mine";
        left = left.replace(typed, () => "");
        return "strayed";
      });
      found = rest(after);
    }
    if (found === null) return;
    const { box, state: around, old } = found;
    const edits = diffTokens(around, box);
    const far = length(edits);
    // Others took out what they took out, act or no act. If more is missing, its letters were read into others'.
    const more = taken(edits, (at) => old[at]) > gone;
    // As near as before it: what it wrote stands at that place already, whoever wrote it.
    if (!more && far <= best.far) best = { acts: index + 1, far };
  });
  return best.acts;
}

/** Whether every word these acts put into the box is in `html`, written on in or not. */
function standsIn(acts: readonly Typed[], html: string): boolean {
  const had = counted(wordTokens(acts[0].before.join("")));
  const words = wordTokens(acts[acts.length - 1].after.join(""));
  return words
    .map((word) => word.trim())
    .every((word) => word === "" || (had.get(word) ?? 0) > 0 || html.includes(word));
}

/**
 * How many of the acts the box has by its plain words: `"exactly"` where it says what it said after one of them, `"with more"`
 * where others only added to that. `null` where neither is so.
 */
function plainlyArrived(
  acts: readonly Typed[],
  now: readonly string[],
): { readonly acts: number; readonly how: "exactly" | "with more" } | null {
  const words = (letters: readonly string[]) => wordTokens(letters.join(""));
  const said = now.join("");
  // Between two acts stands what others wrote meanwhile: the box may be from before that or from after it.
  const states = acts.flatMap(({ before, after }, index) => [
    { acts: index, text: before },
    { acts: index + 1, text: after },
  ]);
  const same = states.filter(({ text }) => text.join("") === said).pop();
  if (same !== undefined) return { acts: same.acts, how: "exactly" };
  const box = words(now);
  let best: { acts: number; far: number } | null = null;
  for (const { acts: count, text } of states) {
    const edits = diffTokens(words(text), box);
    if (edits.some(({ from, to }) => to > from)) continue;
    const far = edits.reduce((sum, { insert }) => sum + insert.join("").length, 0);
    if (best === null || far <= best.far) best = { acts: count, far };
  }
  return best === null ? null : { acts: best.acts, how: "with more" };
}

/** How many of the letters `counts` names the edits take out. */
const taken = (edits: readonly TokenEdit[], counts: (at: number) => boolean): number =>
  edits.reduce((sum, { from, to }) => {
    let out = 0;
    for (let at = from; at < to; at += 1) if (counts(at)) out += 1;
    return sum + out;
  }, 0);

const length = (edits: readonly TokenEdit[]): number =>
  edits.reduce((sum, { from, to, insert }) => sum + to - from + insert.length, 0);

/** One act on one element, done again on it as it is `now`. */
function again(
  before: PageElement | null,
  after: PageElement | null,
  now: PageElement | null,
  /** The words of the act are in the box already. */
  arrived: boolean,
): PageElement | null {
  if (before === null) return now ?? after;
  if (after === null) {
    // Changed by somebody since: it is their work too, and stays.
    if (now === null || now.rev > before.rev) return now;
    return samePlace(now, before) && sameContent(now, before) ? null : now;
  }
  // Somebody took away what I changed: a change beats a removal.
  if (now === null) return after;
  // As the model takes back only what is still this person's, as a whole (KB/AD-9): an element somebody changed since at
  // least as often is theirs in place, shape and look, and the act does not pick parts out of it.
  const whole = after.rev > now.rev ? after : now;
  if (before.type !== "text" || after.type !== "text" || now.type !== "text") return whole;
  // The words go for themselves: they are merged letter by letter, and raise no revision.
  const html =
    arrived || before.html === after.html
      ? now.html
      : carryWords(before.html, after.html, now.html);
  if (html === (whole as typeof now).html) return whole;
  return Object.assign(withRev(whole, whole.rev), { html });
}

export interface Replay {
  /** The rows as they last stood here: where an element goes whose row is gone. */
  readonly rows?: readonly string[];
  /** The text may hold some of the acts already. */
  readonly mayBeThere?: (index: number) => boolean;
  /** The text is known to have the act: its words are not looked for, and not typed again. */
  readonly isThere?: (index: number) => boolean;
  /** The text had the act, and has no letter left of the element `id` it names: somebody took that away since. */
  readonly isErased?: (index: number, id: string) => boolean;
  /** The act was in the live text at the server: a word of it that others wrote on in is not typed again. */
  readonly isSure?: (index: number) => boolean;
  /** Whose act it is: one writer's acts arrive in their order, those of two in any. */
  readonly writer?: (index: number) => string;
}

/** The acts on a box of the page whose words are there; by the act's place and the box's id. */
function wordsThere(page: PageState, acts: readonly PageAct[], how: Replay): Set<string> {
  const chains = new Map<string, { id: string; at: number[]; typed: Typed[] }>();
  const found = new Set<string>();
  acts.forEach((act, index) => {
    if (how.isThere?.(index) === true) {
      for (const { id } of act.elements) found.add(`${index} ${id}`);
      return;
    }
    if (how.mayBeThere?.(index) === false) return;
    for (const { id, before, after } of act.elements) {
      const [was, is] = [read(before), read(after)];
      if (was?.type !== "text" || is?.type !== "text" || was.html === is.html) continue;
      const key = `${how.writer?.(index) ?? ""} ${id}`;
      const chain = chains.get(key) ?? { id, at: [], typed: [] };
      chain.at.push(index);
      chain.typed.push({ before: htmlTokens(was.html), after: htmlTokens(is.html) });
      chains.set(key, chain);
    }
  });
  for (const { id, at, typed } of chains.values()) {
    const now = page.doc.elements.get(id);
    if (now?.type !== "text") continue;
    const strayed = page.lines
      .flatMap(({ tokens }) => tokens)
      .flatMap((token) => (token.t === "husk" && token.id === id ? [token.html] : []))
      .join("");
    // The page shows them behind the box's own words.
    const inPlace = now.html.endsWith(strayed)
      ? now.html.slice(0, now.html.length - strayed.length)
      : now.html;
    // Moved by two at once a box stands on two lines, and shows the words of both: each may have them by itself.
    const lines = page.lines
      .flatMap(({ tokens }) => tokens)
      .flatMap((token) =>
        token.t === "element" && token.id === id && token.element.type === "text"
          ? [token.element.html]
          : [],
      );
    const plainly =
      strayed === "" && lines.length < 2 ? plainlyArrived(typed, htmlTokens(now.html)) : null;
    if (plainly?.how === "exactly") {
      for (const index of at.slice(0, plainly.acts)) found.add(`${index} ${id}`);
      continue;
    }
    const arrived = Math.max(
      plainly?.acts ?? 0,
      // As it is shown: what others typed where the box had stood is in the acts' own words by now.
      arrivedWords(typed, htmlTokens(now.html), ""),
      ...[...new Set([inPlace, ...lines])].map((html) =>
        arrivedWords(typed, htmlTokens(html), strayed),
      ),
    );
    const sure = at.filter((index) => how.isSure?.(index) === true).length;
    const loosely = sure > arrived && standsIn(typed.slice(0, sure), now.html) ? sure : arrived;
    for (const index of at.slice(0, loosely)) found.add(`${index} ${id}`);
  }
  return found;
}

/** `act` without what was on the page and is seen to be gone: it is not put there again. */
export function withoutErased(act: PageAct, erased: Erased): PageAct {
  const back = ({ id, after }: PageAct["elements"][number]) =>
    after !== null && erased[id] !== undefined && revisionOf(after.line) <= erased[id];
  return act.elements.some(back)
    ? { ...act, elements: act.elements.filter((one) => !back(one)) }
    : act;
}

/** Whether all acts on an element are known to be one writer's: then each of them knew of those before it. */
function ofOneWriter(acts: readonly PageAct[], how: Replay): (id: string) => boolean {
  const writers = new Map<string, Set<string>>();
  acts.forEach(({ elements }, index) => {
    for (const { id } of elements) {
      writers.set(id, (writers.get(id) ?? new Set()).add(how.writer?.(index) ?? ""));
    }
  });
  return (id) => {
    const by = writers.get(id);
    return by?.size === 1 && !by.has("");
  };
}

/** The page without the loose letters that the acts to be done again put into a box. */
export function withoutMoved(text: string, acts: readonly PageAct[], how: Replay = {}): string {
  return acts.reduce((now, { moved, elements }, index) => {
    if (moved === undefined || how.isThere?.(index) === true) return now;
    const added = elements.filter(({ before, after }) => before === null && after !== null);
    // The box is there: its letters went from where they lay in the same change.
    if (added.length === 0 || added.some(({ id }) => now.includes(`id="${id}`))) return now;
    // If a later act in `acts` removes any of these boxes (without re-adding it), do not touch loose text.
    const removedLater = added.some(({ id }) => {
      let present = true;
      for (let j = index + 1; j < acts.length; j += 1) {
        const entry = acts[j].elements.find((one) => one.id === id);
        if (entry !== undefined) present = entry.after !== null;
      }
      return !present;
    });
    if (removedLater) return now;
    const bands = new Set(
      added.map(({ after }) => after?.band).filter((band): band is string => band !== undefined),
    );
    return withoutLooseAll(now, moved, bands);
  }, text);
}

/**
 * Drops earlier edits of the same writer on a box whose unseen letters a later act already moved
 * into a box of its own (`movedFrom`). Keeps array indices intact for `how`.
 */
function withoutSuperseded(acts: readonly PageAct[], how: Replay): readonly PageAct[] {
  const takenAt = new Map<string, number>();
  acts.forEach((act, index) => {
    if (act.movedFrom === undefined) return;
    const by = how.writer?.(index) ?? "";
    for (const id of act.movedFrom) takenAt.set(`${by}\0${id}`, index);
  });
  if (takenAt.size === 0) return acts;
  return acts.map((act, index) => {
    const by = how.writer?.(index) ?? "";
    const drop = ({ id }: PageAct["elements"][number]) =>
      index < (takenAt.get(`${by}\0${id}`) ?? -1);
    return act.elements.some(drop)
      ? { ...act, elements: act.elements.filter((one) => !drop(one)) }
      : act;
  });
}

interface LooseSegment {
  readonly text: string;
  readonly at: number;
  readonly band: string;
  readonly boundaries: ReadonlySet<number>;
}

/**
 * Cuts all `moved` strings out of loose segments of `text` atomically: longest first, non-overlapping,
 * respecting HTML token and spaced word boundaries, and scoped to `targetBands` (and bands above them)
 * unless a target band is gone.
 */
function withoutLooseAll(
  text: string,
  moved: readonly string[],
  targetBands: ReadonlySet<string>,
): string {
  const pieces = moved.filter((one) => one !== "").sort((a, b) => b.length - a.length);
  if (pieces.length === 0) return text;
  const allSegments: LooseSegment[] = [];
  const presentOrder: string[] = [];
  const presentIndex = new Map<string, number>();
  let band = "";
  let start = 0;
  for (const line of readLines(text)) {
    for (const [from, to] of looseRanges(line)) {
      let segBand = band;
      for (const token of line.tokens) {
        if (token.to > from) break;
        if (token.t === "open") segBand = token.value;
        else if (token.t === "close" || token.t === "end") segBand = "";
      }
      const segText = line.text.slice(from, to);
      allSegments.push({
        text: segText,
        at: start + from,
        band: segBand,
        boundaries: tokenBoundaries(segText),
      });
    }
    for (const token of line.tokens) {
      if (token.t === "open") {
        band = token.value;
        if (!presentIndex.has(band)) {
          presentIndex.set(band, presentOrder.length);
          presentOrder.push(band);
        }
      } else if (token.t === "close" || token.t === "end") {
        band = "";
      }
    }
    start += line.text.length;
  }
  if (allSegments.length === 0) return text;

  const pickCuts = (segments: readonly LooseSegment[]): Range[] | null => {
    const placed: {
      readonly seg: number;
      readonly from: number;
      readonly to: number;
      readonly short: boolean;
    }[] = [];
    for (const piece of pieces) {
      const short = isShortSpaced(piece);
      let chosen: (typeof placed)[number] | null = null;
      let fallback: (typeof placed)[number] | null = null;
      for (let s = 0; s < segments.length && chosen === null; s += 1) {
        const { text: segText, boundaries } = segments[s];
        for (let i = segText.indexOf(piece); i !== -1; i = segText.indexOf(piece, i + 1)) {
          const end = i + piece.length;
          if (!boundaries.has(i) || !boundaries.has(end)) continue;
          if (placed.some((p) => p.seg === s && i < p.to && p.from < end)) continue;
          const cand = { seg: s, from: i, to: end, short };
          const whole = coversSegment(segText, [[i, end]]);
          if (!splitsSpacedWord(segText, i, end) && (!short || whole)) {
            chosen = cand;
            break;
          }
          fallback ??= cand;
        }
      }
      const hit = chosen ?? fallback;
      if (hit === null) return null;
      placed.push(hit);
    }
    // Validate coalesced cuts per segment: no torn spaced words, and short spaced runs must cover the segment.
    const bySeg = new Map<number, (typeof placed)[number][]>();
    for (const item of placed) {
      const list = bySeg.get(item.seg);
      if (list === undefined) bySeg.set(item.seg, [item]);
      else list.push(item);
    }
    for (const [s, items] of bySeg) {
      const segText = segments[s].text;
      const merged = coalesce(items.map(({ from, to }) => [from, to] as const));
      if (merged.some(([a, b]) => splitsSpacedWord(segText, a, b))) return null;
      if (
        items.some(({ short }) => short) &&
        (merged.length !== 1 || !coversSegment(segText, merged))
      ) {
        return null;
      }
    }
    return placed
      .map(({ seg, from, to }): Range => [segments[seg].at + from, segments[seg].at + to])
      .sort((a, b) => a[0] - b[0]);
  };

  // `below()` + `settle()` places `left-…` in the removed box's band or one or more bands below it.
  // Prefer the target band and the band right above it, then bands at or above it; only fall back to all bands if a target band is gone.
  const nearBands = new Set<string>(targetBands);
  let maxRow = -1;
  let missingBand = false;
  for (const id of targetBands) {
    const row = presentIndex.get(id);
    if (row === undefined) {
      missingBand = true;
      continue;
    }
    if (row > maxRow) maxRow = row;
    if (row > 0) nearBands.add(presentOrder[row - 1]);
  }
  const near =
    targetBands.size === 0
      ? allSegments
      : allSegments.filter((seg) => seg.band === "" || nearBands.has(seg.band));
  const atOrAbove =
    maxRow < 0
      ? allSegments
      : allSegments.filter(
          (seg) =>
            seg.band === "" || (presentIndex.get(seg.band) ?? Number.POSITIVE_INFINITY) <= maxRow,
        );
  const cuts =
    pickCuts(near) ?? pickCuts(atOrAbove) ?? (missingBand ? pickCuts(allSegments) : null);
  if (cuts === null) return text;
  let out = "";
  let at = 0;
  for (const [from, to] of cuts) {
    out += text.slice(at, from);
    at = to;
  }
  return out + text.slice(at);
}

/** Does `acts` again on the page `text`, one after another. */
export function replay(given: string, rawActs: readonly PageAct[], how: Replay = {}): string {
  if (rawActs.length === 0) return given;
  const acts = withoutSuperseded(rawActs, how);
  const text = withoutMoved(given, acts, how);
  const lines = readLines(text);
  const start: PageState = { text, lines, doc: assemble(lines, null) };
  const orders = [how.rows, ...acts.map((act) => act.rows?.order)];
  const context: OpContext = { newId: newElementId, goneBands: above(orders) };

  const now = new Map<string, PageElement | null>();
  const added = new Set<string>();
  const removed = new Set<string>();
  let order: readonly string[] = [];
  let meta = start.doc.meta;
  const words = wordsThere(start, acts, how);
  const isOfOne = ofOneWriter(acts, how);
  acts.forEach((act, index) => {
    const there = how.isThere?.(index) === true;
    for (const { id, before, after } of act.elements) {
      // Taken away once already: whoever put it there again since meant it.
      if (there && after === null) continue;
      const known = now.get(id);
      const present = known === undefined ? (start.doc.elements.get(id) ?? null) : known;
      if (there && present === null && how.isErased?.(index, id) === true) continue;
      if (!start.doc.elements.has(id) && isOfOne(id)) {
        // A merge tore it. The act shows it whole as its writer had it, with all that others had done to it by then.
        now.set(id, read(after));
        continue;
      }
      now.set(id, again(read(before), read(after), present, words.has(`${index} ${id}`)));
    }
    if (act.rows !== undefined) {
      order = act.rows.order;
      for (const id of act.rows.added) {
        added.add(id);
        removed.delete(id);
      }
      for (const id of there ? [] : act.rows.removed) {
        removed.add(id);
        added.delete(id);
      }
    }
    if (act.meta !== undefined) meta = carriedMeta(act.meta.before, act.meta.after, meta);
  });

  const rowOf = new Map<string, number>();
  for (const { elements } of acts) {
    for (const { before, after } of elements) {
      for (const one of [before, after]) if (one?.row !== undefined) rowOf.set(one.band, one.row);
    }
  }
  const here = new Set(start.doc.bands.map(({ id }) => id));
  /** An element whose row nobody names any more goes to the row that is as far down the page now. */
  const placed = (element: PageElement): PageElement => {
    const { band } = element;
    const row = rowOf.get(band);
    const known = here.has(band) || added.has(band) || context.goneBands.has(band);
    if (known || row === undefined) return element;
    return ofBand(element, start.doc.bands[Math.min(row, start.doc.bands.length - 1)].id);
  };

  const [fresh, changed, gone]: [PageElement[], PageElement[], string[]] = [[], [], []];
  for (const [id, stands] of now) {
    const element = stands === null ? null : placed(stands);
    const there = start.doc.elements.get(id);
    if (element === null) {
      if (there !== undefined) gone.push(id);
    } else if (there === undefined) fresh.push(element);
    else if (element !== there) changed.push(element);
  }
  let state = start;
  const step = (splices: TextSplice[]) => {
    state = patch(state, splices);
  };
  const op = (one: PageOp) => step(opSplices(state, one, context));
  const bands = order.map((id) => ({ id }));
  if (added.size > 0) step(restoreBands(state, added, bands, context));
  if (changed.length > 0) op({ kind: "replace", elements: changed });
  if (fresh.length > 0) op({ kind: "add", elements: fresh });
  if (gone.length > 0) op({ kind: "remove", ids: gone });
  if (removed.size > 0) op({ kind: "close", bands: [...removed] });
  if (meta !== start.doc.meta) op({ kind: "meta", meta });
  return state.text;
}

/** For every row the one that stood above it, by the last order that names it. */
function above(orders: readonly (readonly string[] | undefined)[]): Map<string, string | null> {
  const found = new Map<string, string | null>();
  for (const order of orders) {
    order?.forEach((id, at) => {
      found.set(id, order[at - 1] ?? null);
    });
  }
  return found;
}

function carriedMeta(before: PageMeta, after: PageMeta, now: PageMeta): PageMeta {
  const next = <K extends keyof PageMeta>(key: K): PageMeta[K] =>
    before[key] !== after[key] && now[key] === before[key] ? after[key] : now[key];
  const [title, template, width] = [next("title"), next("template"), next("width")];
  const same = title === now.title && template === now.template && width === now.width;
  return same ? now : { title, template, width };
}

/** Whether each of `words` stands among `others`, as it is or typed on: `pee` in `peer`. A single letter is a word. */
const within = (words: readonly string[], others: readonly string[]): boolean =>
  eachIn(words, others, (word, other) => word.length > 1 && other.startsWith(word));

/**
 * Takes a word out of `others`, if it is there as it was written: `the` is not in `other`, nor in `then`. Scripts that put
 * no space between words have it wherever its letters stand together.
 */
function takeWord(word: string, others: string[]): boolean {
  const plain = word.trim();
  const same = others.findIndex((other) => other.trim() === plain);
  const at =
    same >= 0 || !isSpaceless(plain) ? same : others.findIndex((other) => other.includes(plain));
  if (at < 0) return false;
  // What else stands in it may be another one's.
  others[at] = others[at].replace(plain, () => "");
  return true;
}

const isSpaceless = (word: string): boolean => !/[\p{L}\d]/u.test(word.replace(SPACELESS, ""));

const SPACELESS =
  /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Thai}\p{Script=Lao}\p{Script=Khmer}\p{Script=Myanmar}]/gu;

function eachIn(
  words: readonly string[],
  others: readonly string[],
  holds: (word: string, other: string) => boolean,
): boolean {
  const left = others.map((one) => one.trim());
  return words.every((one) => {
    const word = one.trim();
    if (word === "") return true;
    const same = left.indexOf(word);
    const at = same >= 0 ? same : left.findIndex((other) => holds(word, other));
    if (at >= 0) left.splice(at, 1);
    return at >= 0;
  });
}

/**
 * The words of two texts of one box, neither known to be the newer. Where they differ the one that holds all of the
 * other counts, else both stand, each as a word: letters of two people mixed into one word are nobody's.
 */
function bothWords(theirs: string, mine: string): string {
  const own = wordTokens(theirs);
  const [none, there] = [new Map<string, number>(), counted(own)];
  const all: string[] = [];
  let at = 0;
  for (const { from, to, insert } of diffTokens(own, wordTokens(mine))) {
    all.push(...own.slice(at, from));
    const was = own.slice(from, to);
    // Words both have stand once, though in another order.
    const added = missingOf(insert, none, there);
    if (within(added, was)) all.push(...was);
    else if (within(was, added)) all.push(...added);
    else all.push(...was, ...added);
    at = to;
  }
  all.push(...own.slice(at));
  return sanitizeHtml(fromWords(all));
}

/** What an earlier version of a page had and a later one does not: somebody took it out. */
export function erasedBetween(earlier: string, later: string): Erased {
  const { elements } = assemble(readLines(later), null);
  const gone: Record<string, number> = {};
  for (const { id, rev } of assemble(readLines(earlier), null).elements.values()) {
    if (!elements.has(id)) gone[id] = rev;
  }
  return gone;
}

/** The page `text` without what was seen to go from it since. */
export function without(text: string, erased: Erased): string {
  const lines = readLines(text);
  const state: PageState = { text, lines, doc: assemble(lines, null) };
  const ids = [...state.doc.elements.values()]
    .filter(({ id, rev }) => rev <= (erased[id] ?? -1))
    .map(({ id }) => id);
  if (ids.length === 0) return text;
  const context: OpContext = { newId: newElementId, goneBands: new Map() };
  return patch(state, opSplices(state, { kind: "remove", ids }, context)).text;
}

/**
 * The page `text` with everything `shown` has beside it, where nobody can tell which of the two is the
 * newer: a file while its live text ran ahead, or a live text that has not taken a file's change in yet.
 * What only one of them holds stays, since a stroke too many is erased and one too few is gone; but for what
 * was seen to go from the page: `erased` has the revision each had then. A text known to be the `newest` keeps all it has:
 * who put it back there knew.
 */
export function together(text: string, shown: string, erased: Erased = {}, newest = false): string {
  if (text === shown) return text;
  const lines = readLines(text);
  let state: PageState = { text, lines, doc: assemble(lines, null) };
  const other = assemble(readLines(shown), null);
  const rows = other.bands.map(({ id }) => id);
  const context: OpContext = { newId: newElementId, goneBands: above([rows]) };
  const fresh: PageElement[] = [];
  const changed: PageElement[] = [];
  for (const [id, mine] of other.elements) {
    const theirs = state.doc.elements.get(id);
    if (theirs === undefined) {
      if (mine.rev > (erased[id] ?? -1)) fresh.push(mine);
      continue;
    }
    const newer = mine.rev > theirs.rev ? mine : theirs;
    if (mine.type === "text" && theirs.type === "text" && mine.html !== theirs.html) {
      const html = bothWords(theirs.html, mine.html);
      changed.push(Object.assign(withRev(newer, newer.rev), { html }));
    } else if (newer === mine) changed.push(mine);
  }
  const step = (splices: TextSplice[]) => {
    state = patch(state, splices);
  };
  const gone = [...state.doc.elements.values()].filter(
    ({ id, rev }) => !newest && !other.elements.has(id) && rev <= (erased[id] ?? -1),
  );
  if (gone.length > 0) {
    step(opSplices(state, { kind: "remove", ids: gone.map(({ id }) => id) }, context));
  }
  step(restoreBands(state, new Set(rows), other.bands, context));
  if (changed.length > 0) {
    step(opSplices(state, { kind: "replace", elements: changed }, context));
  }
  if (fresh.length > 0) step(opSplices(state, { kind: "add", elements: fresh }, context));
  return state.text;
}
