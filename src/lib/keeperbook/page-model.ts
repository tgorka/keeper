/**
 * The open page (KB/AD-2, KB/AD-9): its text and its model, always equal. The model is read from the text and
 * from nothing else, so everybody with the same text sees the same page; an act changes the text and the lines it
 * touched are read again.
 */
import {
  assemble,
  hasTraces,
  type Line,
  NO_BAND,
  newElementId,
  parsePage,
  type Range,
  readLine,
  readLines,
  splitLines,
  withRev,
} from "./format";
import {
  firstBand,
  lineAt,
  lineStarts,
  type OpContext,
  opSplices,
  type PageState,
  patch,
  restoreBands,
  SpliceLog,
  sameContent,
  sweepSplices,
  type Touched,
  touch,
} from "./ops";
import {
  bandRange,
  coalesce,
  type Loose,
  looseIn,
  lostFrom,
  movedAlong,
  type OwnLetters,
  ownAmong,
  placeAfter,
  putIn,
  restoredOn,
  typedOn,
} from "./own-letters";
import { pageSplices } from "./page-diff";
import { TEXT_SIZES } from "./page-style";
import { htmlTokens, sanitizeHtml } from "./sanitize";
import type {
  Band,
  PageChange,
  PageDoc,
  PageElement,
  PageMeta,
  PageModel,
  PageOp,
  TextElement,
  TextSplice,
} from "./types";
import { diffTokens, type TokenEdit } from "./words";

export { newElementId } from "./format";

/** Acts a person can take back. */
const MAX_UNDO = 1000;

/**
 * What one act of this person changed, and nothing else: an element that only looks different because of it (a narrower
 * page draws what lies outside at its edge) is not part of it.
 */
interface Act {
  /** Everything others changed up to this moment was there before the act. */
  readonly at: number;
  readonly elements: ReadonlyMap<
    string,
    { readonly before: PageElement | undefined; readonly after: PageElement | undefined }
  >;
  readonly addedBands: ReadonlySet<string>;
  readonly removedBands: ReadonlySet<string>;
  readonly bandsBefore: readonly Band[];
  readonly metaBefore: PageMeta;
  readonly metaAfter: PageMeta;
  /** What reached over the edge already when the page was narrower: it does not need the width the act gave. */
  readonly over: ReadonlyMap<string, PageElement>;
  /** This window's own-letter marks before the act, for text boxes it changed. */
  readonly own: ReadonlyMap<string, OwnLetters>;
}

/** When others last changed something. This, not a likeness of values, says what is still this person's to take back. */
interface OthersWork {
  /** Place, shape, look, or that the element is there at all. */
  readonly element: Map<string, number>;
  /** Any word of a text box. */
  readonly words: Map<string, number>;
  /** Which letters of it, for the boxes others have written in. */
  readonly letters: Map<string, Touches>;
  readonly meta: Map<"template" | "width", number>;
}

/** When others last touched each letter of a box, and each place between two letters, the ends included. */
interface Touches {
  readonly letters: readonly number[];
  readonly gaps: readonly number[];
}

export interface PageModelOptions {
  /** For tests that have to be repeatable. */
  readonly newId?: () => string;
}

/** What differs between two versions of the page; `among` when only these can. */
function changedIds(before: PageDoc, after: PageDoc, among: Iterable<string> | null): Set<string> {
  const out = new Set<string>();
  for (const id of among ?? [...before.elements.keys(), ...after.elements.keys()]) {
    if (before.elements.get(id) !== after.elements.get(id)) out.add(id);
  }
  return out;
}

/** How many letters two texts have in common at the front and, apart from those, at the back. */
function sameEnds(a: string, b: string): { readonly front: number; readonly back: number } {
  const longest = (max: number, same: (length: number) => boolean) => {
    let low = 0;
    let high = max;
    while (low < high) {
      const mid = (low + high + 1) >> 1;
      if (same(mid)) low = mid;
      else high = mid - 1;
    }
    return low;
  };
  const short = Math.min(a.length, b.length);
  const front = longest(short, (length) => a.slice(0, length) === b.slice(0, length));
  const back = longest(
    short - front,
    (length) => a.slice(a.length - length) === b.slice(b.length - length),
  );
  return { front, back };
}

function missing(from: readonly Band[], other: readonly Band[]): Set<string> {
  if (from === other) return new Set();
  const there = new Set(other.map((band) => band.id));
  return new Set(from.map((band) => band.id).filter((id) => !there.has(id)));
}

/** `x` as a page of this width shows it: what begins beyond the edge is drawn just inside. */
const shownX = (x: number, width: number) => Math.min(x, width - 10);

const wordsOf = (element: PageElement | undefined) =>
  element?.type === "text" ? element.html : null;

/** Whether two versions of an element are one but for its words, its revision and what the page around it does. */
function sameLook(old: PageElement, now: PageElement, width: number): boolean {
  const words = old.type === "text" && now.type === "text" ? { ...now, html: old.html } : now;
  return (
    sameContent(old, words) && old.y === now.y && shownX(old.x, width) === shownX(now.x, width)
  );
}

function isOver(element: PageElement, width: number): boolean {
  let right = element.x;
  if (element.type === "stroke") {
    for (let i = 0; i < element.points.length; i += 2) {
      right = Math.max(right, element.x + element.points[i] / 10);
    }
  } else {
    right += element.w;
  }
  return right > width || element.x >= width - 10;
}

function actBetween(
  before: PageDoc,
  after: PageDoc,
  changed: ReadonlySet<string>,
  at: number,
  ownBefore: ReadonlyMap<string, OwnLetters>,
): Act {
  const elements = new Map<string, { before?: PageElement; after?: PageElement }>();
  const own = new Map<string, OwnLetters>();
  for (const id of changed) {
    const [old, now] = [before.elements.get(id), after.elements.get(id)];
    // An act raises the revision of what it changes, all but the words.
    const mine = old?.rev !== now?.rev || wordsOf(old) !== wordsOf(now);
    if (mine) {
      elements.set(id, { before: old, after: now });
      const marks = ownBefore.get(id);
      if (marks !== undefined) own.set(id, marks);
    }
  }
  const over = new Map<string, PageElement>();
  const { width } = before.meta;
  if (width < after.meta.width) {
    for (const [id, element] of before.elements) if (isOver(element, width)) over.set(id, element);
  }
  return {
    at,
    elements: elements as Act["elements"],
    addedBands: missing(after.bands, before.bands),
    removedBands: missing(before.bands, after.bands),
    bandsBefore: before.bands,
    metaBefore: before.meta,
    metaAfter: after.meta,
    over,
    own,
  };
}

/**
 * All places an edit may have been made at: where the same letter stands several times in a row, nobody can tell from the
 * texts which of them came or went. In places of the text the edit is counted in.
 */
function reach(
  text: readonly string[],
  { from, to, insert }: TokenEdit,
): readonly [number, number] {
  if (from < to && insert.length > 0) return [from, to];
  // What moves along: the letters taken out, or those put in.
  const chunk = from < to ? text.slice(from, to) : insert;
  let [low, high] = [from, to];
  while (low > 0 && text[low - 1] === chunk[chunk.length - 1 - ((from - low) % chunk.length)]) {
    low -= 1;
  }
  while (high < text.length && text[high] === chunk[(high - to) % chunk.length]) high += 1;
  return [low, high];
}

/** The marks after somebody changed the words; `at` for others, `null` for this person. */
function touchedBy(
  old: string,
  now: string,
  marks: Touches | undefined,
  at: number | null,
): Touches {
  const text = htmlTokens(old);
  const known = marks !== undefined && marks.letters.length === text.length;
  const letters = known ? [...marks.letters] : text.map(() => 0);
  const gaps = known ? [...marks.gaps] : [0, ...letters];
  const edits = diffTokens(text, htmlTokens(now));
  if (at !== null) {
    for (const edit of edits) {
      // What is put in touches no letter, and as long as it stands there the text itself shows it.
      if (edit.from === edit.to) continue;
      const [low, high] = reach(text, edit);
      for (let i = low; i < high; i += 1) letters[i] = at;
      for (let i = low; i <= high; i += 1) gaps[i] = at;
    }
  }
  const [nextLetters, nextGaps]: [number[], number[]] = [[], []];
  let next = 0;
  for (const { from, to, insert } of edits) {
    for (; next < from; next += 1) {
      nextGaps.push(gaps[next]);
      nextLetters.push(letters[next]);
    }
    // What somebody did at this place is not forgotten when I write or delete there.
    let here = gaps[from];
    for (let i = from; i < to; i += 1) here = Math.max(here, letters[i], gaps[i + 1]);
    if (insert.length > 0) nextGaps.push(here);
    // Put in the place of something, it is known whose it is. Put in between, the text shows it, unless something went from
    // that place before: then it may be the same letter again, and somebody else's now.
    const mark = from < to && at !== null ? at : here;
    insert.forEach((_, i) => {
      nextLetters.push(mark);
      if (i > 0) nextGaps.push(mark);
    });
    gaps[to] = here;
    next = to;
  }
  for (; next < text.length; next += 1) {
    nextGaps.push(gaps[next]);
    nextLetters.push(letters[next]);
  }
  nextGaps.push(gaps[text.length]);
  return { letters: nextLetters, gaps: nextGaps };
}

/**
 * The words with exactly my change taken back, or `null` when somebody has changed or touched one of its letters since: there
 * is no telling then what the words would be without me, and a mixture is what nobody wrote.
 */
function wordsBack(
  before: string,
  after: string,
  now: string,
  isTouched: (from: number, to: number, inside: boolean) => boolean,
): string | null {
  const text = htmlTokens(after);
  const since = diffTokens(text, htmlTokens(now)).map((edit) => ({
    edit,
    zone: reach(text, edit),
  }));
  const out = htmlTokens(now);
  for (const mine of diffTokens(text, htmlTokens(before)).reverse()) {
    // Letters I only put in go without a trace, whatever stands beside them. Where a letter has to come back, the place
    // itself must be as I left it.
    const only = mine.insert.length === 0;
    const [low, high] = reach(text, mine);
    let shift = 0;
    for (const { edit, zone } of since) {
      const grown = edit.insert.length - (edit.to - edit.from);
      if (only && edit.from === edit.to) {
        // What was put in beside mine, as far as the texts can tell: "us " and "two " have a space each, whosever it is.
        if (zone[0] <= mine.from) shift += grown;
        else if (zone[1] < mine.to) return null;
      } else if (only ? zone[0] < high && zone[1] > low : zone[0] <= high && zone[1] >= low) {
        return null;
      } else if (edit.to <= mine.from) {
        shift += grown;
      }
    }
    const [from, to] = [mine.from + shift, mine.to + shift];
    if (isTouched(from, to, only)) return null;
    if (out.slice(from, to).join("") !== text.slice(mine.from, mine.to).join("")) return null;
    out.splice(mine.from + shift, mine.to - mine.from, ...mine.insert);
  }
  const words = out.join("");
  // A tag of mine around something of theirs, or the other way round: no part can go without the other.
  return sanitizeHtml(words) === words ? words : null;
}

/**
 * Whether the box says `html` after the splices. One that several people moved at once stands on more than one line, and its
 * words are read from all of them; then what was asked for is not always what is read.
 */
function saysExactly(
  state: PageState,
  splices: readonly TextSplice[],
  id: string,
  html: string,
): boolean {
  let lines = 0;
  for (const { tokens } of state.lines) {
    for (const token of tokens) {
      if ((token.t === "element" || token.t === "husk") && token.id === id) lines += 1;
    }
  }
  if (lines < 2) return true;
  let text = "";
  let at = 0;
  for (const { from, to, insert } of splices) {
    text += state.text.slice(at, from) + insert;
    at = to;
  }
  return wordsOf(parsePage(text + state.text.slice(at)).elements.get(id)) === html;
}

function isEmpty({ elements, addedBands, removedBands, metaBefore, metaAfter }: Act): boolean {
  return (
    elements.size + addedBands.size + removedBands.size === 0 &&
    metaBefore.template === metaAfter.template &&
    metaBefore.width === metaAfter.width
  );
}

type Listener = (change: PageChange) => void;

/** A box that went while this window typed in it, and its letters. */
interface Left extends Loose {
  readonly box: TextElement;
  readonly lost: OwnLetters;
}

/** How the id begins of a box that holds what was typed into one that went. An attribute could stay behind alone after a merge. */
const LEFT = "left-";

/** A line below where the box stood, so that both can be read if it comes back. */
const below = ({ box, html }: Left, id: string): TextElement => {
  const lines = 1 + (box.html.match(/<(?:br|li)\b/g)?.length ?? 0);
  const y = box.y + lines * TEXT_SIZES[box.size].line;
  return { ...box, id: `${LEFT}${id}`, rev: 1, y, html };
};

class Model implements PageModel {
  private state: PageState;
  /** Counts the changes of others. */
  private clock = 0;
  private readonly others: OthersWork = {
    element: new Map(),
    words: new Map(),
    letters: new Map(),
    meta: new Map(),
  };
  private undoActs: Act[] = [];
  private redoActs: Act[] = [];
  private readonly listeners = new Set<Listener>();
  /** Changes that wait until those before them have been told, each with those who listened when it was made. */
  private readonly untold: { readonly change: PageChange; readonly to: readonly Listener[] }[] = [];
  private telling = false;
  private readonly goneBands = new Map<string, string | null>();
  private readonly context: OpContext;
  /** Which letters this window typed, for every box it typed in. */
  private readonly own = new Map<string, OwnLetters>();
  /** Counts the acts of this window that changed words. */
  private typing = 0;
  private left: readonly Left[] = [];

  constructor(text: string, options: PageModelOptions) {
    const lines = readLines(text);
    this.state = { text, lines, doc: assemble(lines, null) };
    this.context = { newId: options.newId ?? newElementId, goneBands: this.goneBands };
  }

  get doc(): PageDoc {
    return this.state.doc;
  }

  get text(): string {
    return this.state.text;
  }

  get canUndo(): boolean {
    return this.undoActs.length > 0;
  }

  get canRedo(): boolean {
    return this.redoActs.length > 0;
  }

  apply(op: PageOp | readonly PageOp[]): readonly TextSplice[] {
    const given: readonly PageOp[] = "kind" in op ? [op] : op;
    // Rows at the end first: whatever the act puts beyond the page as it was finds its own band there.
    const isEnd = (it: PageOp) => it.kind === "room" && it.before === null;
    const ops = [...given.filter(isEnd), ...given.filter((it) => !isEnd(it))];
    return this.run(
      ops.map((it) => (state: PageState) => opSplices(state, it, this.context)),
      "local",
      (act) => this.remember(act),
    );
  }

  private remember(act: Act): void {
    // A new title is a new name of the file: it has a dialog of its own and is no part of this history.
    if (isEmpty(act)) return;
    this.undoActs.push(act);
    if (this.undoActs.length > MAX_UNDO) this.undoActs.shift();
    this.redoActs = [];
  }

  takeIn(): readonly TextSplice[] {
    const { text } = this.state;
    const { left } = this;
    this.left = [];
    if (left.length === 0) return [];
    const cuts = left.flatMap((one) => one.cuts).sort((a, b) => a[0] - b[0]);
    const elements = left.map((one) => below(one, this.context.newId()));
    const taken = new Map(left.map((one, i) => [one.box.id, elements[i].id]));
    let ok = true;
    return this.run(
      [
        (_state, start) => {
          const shifted = movedAlong(cuts, start);
          if (shifted === null) {
            ok = false;
            return [];
          }
          return shifted.map(([from, to]) => ({ from, to, insert: "" }));
        },
        (state) => (ok ? opSplices(state, { kind: "add", elements }, this.context) : []),
      ],
      "local",
      () => {},
      { moved: cuts.map(([from, to]) => text.slice(from, to)), taken },
    );
  }

  /** The letters of this window that lie loose since `splices` took the line around them away. */
  private leftBy(next: PageState, splices: readonly TextSplice[]): Left[] {
    const { doc, lines } = this.state;
    const [starts, nextStarts] = [lineStarts(lines), lineStarts(next.lines)];
    const inserted = putIn(splices);
    const pending = new Set(this.left.map((one) => one.box.id));
    const taken: Range[] = this.left.flatMap((one) => one.cuts);
    const out: Left[] = [];
    for (const [id, own] of this.own) {
      if (pending.has(id)) continue;
      const box = doc.elements.get(id);
      const now = next.doc.elements.get(id);
      if (box?.type !== "text" || wordsOf(now) === box.html) continue;
      // With pieces of it there a merge tore it: nobody removed it.
      if (now === undefined && hasTraces(next.text, id)) continue;
      // Only proceed when `now` exists if none of the box's previous lines survived (remove + undo, not an in-place edit).
      if (now !== undefined) {
        const oldLineIds = new Set(
          lines.flatMap(({ tokens }) =>
            tokens.flatMap((token) =>
              (token.t === "element" || token.t === "husk") && token.id === id
                ? [token.lineId]
                : [],
            ),
          ),
        );
        const keptLine = next.lines.some(({ tokens }) =>
          tokens.some(
            (token) =>
              (token.t === "element" || token.t === "husk") &&
              token.id === id &&
              oldLineIds.has(token.lineId),
          ),
        );
        if (keptLine) continue;
      }
      const places = coalesce(
        lines.flatMap((line, i) =>
          line.tokens.some(
            (token) => (token.t === "element" || token.t === "husk") && token.id === id,
          )
            ? [placeAfter(splices, starts[i], starts[i] + line.text.length)]
            : [],
        ),
      );
      const loose = places.flatMap((place) => looseIn(next.lines, nextStarts, place));
      const lost = lostFrom(own, wordsOf(now));
      let mine = ownAmong(lost, loose);
      if (mine === null) {
        // With rows and neighbours that went too the letters may have moved within the band's span in this change.
        const band = bandRange(lines, starts, box.band);
        const span: Range | null =
          band !== null
            ? placeAfter(splices, band[0], band[1])
            : doc.bands[0].id === NO_BAND
              ? [0, next.text.length]
              : null;
        if (span !== null) {
          const [bandFrom, bandTo] = span;
          const came = inserted.flatMap(([a, b]) => {
            const [low, high] = [Math.max(a, bandFrom), Math.min(b, bandTo)];
            return low < high ? looseIn(next.lines, nextStarts, [low, high]) : [];
          });
          mine = ownAmong(lost, came);
        }
      }
      if (mine === null || mine.cuts.some(([a, b]) => taken.some(([c, d]) => a < d && c < b)))
        continue;
      taken.push(...mine.cuts);
      out.push({ ...mine, box, lost });
    }
    return out;
  }

  undo(): readonly TextSplice[] {
    return this.reverse(this.undoActs, this.redoActs);
  }

  redo(): readonly TextSplice[] {
    return this.reverse(this.redoActs, this.undoActs);
  }

  acceptRemote(nextText: string, splices?: readonly TextSplice[]): void {
    const { text, lines, doc } = this.state;
    if (nextText === text) return;
    const starts = lineStarts(lines);
    const same = sameEnds(text, nextText);
    // Whole lines only, each with its own break: up to the last one that ends in the part both have at the front.
    let head = lineAt(starts, same.front);
    if (lines.length === 0 || starts[head] > same.front) head = 0;
    const from = starts[head] ?? 0;
    let tail = lines.length;
    let to = nextText.length;
    const grown = nextText.length - text.length;
    if (same.back > 0) {
      // The first line that lies in the part both have at the back and begins there behind a break.
      tail = Math.max(head, lineAt(starts, text.length - same.back));
      while (tail < lines.length) {
        const at = starts[tail] + grown;
        const inBack = starts[tail] >= text.length - same.back;
        if (inBack && at >= from && (at === 0 || nextText.charCodeAt(at - 1) === 10)) break;
        tail += 1;
      }
      to = tail < lines.length ? starts[tail] + grown : nextText.length;
    }
    const touched: Touched = new Set();
    touch(touched, lines.slice(head, tail));
    const known = new Map<string, Line>();
    for (let i = head; i < tail; i += 1) known.set(lines[i].text, lines[i]);
    const next = lines.slice(0, head);
    for (const line of splitLines(nextText.slice(from, to))) {
      const same = known.get(line);
      known.delete(line);
      next.push(same ?? readLine(line));
    }
    touch(touched, next.slice(head));
    for (let i = tail; i < lines.length; i += 1) next.push(lines[i]);
    const state = { text: nextText, lines: next, doc: assemble(next, doc) };
    const needsPlaces = this.left.length > 0 || (this.own.size > 0 && state.doc.unread.size > 0);
    if (needsPlaces) {
      const change = splices ?? pageSplices(text, nextText);
      this.moveLeft(change, state);
      const left = this.leftBy(state, change);
      this.left = [...this.left, ...left];
    }
    this.commit(state, "remote", touched, null);
  }

  private moveLeft(splices: readonly TextSplice[], next?: PageState): void {
    if (this.left.length === 0) return;
    const kept: Left[] = [];
    const shifted: Left[] = [];
    const taken: Range[] = [];
    for (const one of this.left) {
      const cuts = movedAlong(one.cuts, splices);
      if (cuts !== null) {
        kept.push({ ...one, cuts });
        taken.push(...cuts);
      } else if (next !== undefined) {
        shifted.push(one);
      }
    }
    if (shifted.length > 0 && next !== undefined) {
      const { doc, lines } = this.state;
      const [starts, nextStarts] = [lineStarts(lines), lineStarts(next.lines)];
      for (const one of shifted) {
        // When `pageSplices` re-lines loose text onto a neighbouring line (e.g. `</section>`), re-find it in the band.
        const now = next.doc.elements.get(one.box.id);
        if (now === undefined && hasTraces(next.text, one.box.id)) continue;
        const lost = lostFrom(one.lost, wordsOf(now));
        const band = bandRange(lines, starts, one.box.band);
        // Stay scoped to the band if it exists, or to the cuts' own moved span if the band was already closed.
        const ranges: Range[] =
          band !== null
            ? [placeAfter(splices, band[0], band[1])]
            : doc.bands[0].id === NO_BAND
              ? [[0, next.text.length]]
              : coalesce(one.cuts.map(([a, b]) => placeAfter(splices, a, b)));
        const loose = ranges.flatMap((range) => looseIn(next.lines, nextStarts, range));
        const mine = ownAmong(lost, loose);
        if (mine === null || mine.cuts.some(([a, b]) => taken.some(([c, d]) => a < d && c < b))) {
          continue;
        }
        taken.push(...mine.cuts);
        kept.push({ ...one, ...mine, lost });
      }
    }
    this.left = kept;
  }

  /**
   * Whoever listens may act on the page at once. That act is done at once too, on top of the one being told, and is told
   * after it, to everybody in the same order: `change.doc` is the page after that change, `doc` the page as it is.
   */
  subscribe(listener: Listener): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /** Runs steps one after another and tells them as one change. */
  private run(
    steps: readonly ((state: PageState, start: readonly TextSplice[]) => TextSplice[])[],
    origin: PageChange["origin"],
    record: (act: Act) => void,
    extra?: Pick<PageChange, "moved" | "taken">,
    fromAct?: Act,
  ): readonly TextSplice[] {
    const log = new SpliceLog(this.state.text.length);
    let { state } = this;
    let changed = false;
    const touched: Touched = new Set();
    const start = firstBand(state, this.context);
    const step = (splices: TextSplice[]) => {
      if (splices.length === 0) return;
      log.add(splices);
      state = patch(state, splices, touched);
    };
    const base = state;
    step(start);
    const prepared = state;
    for (const make of steps) {
      step(make(state, start));
      changed = state !== prepared;
    }
    if (!changed || state.text === base.text) return [];
    const bands = new Set<string>();
    for (const id of touched) {
      for (const { doc } of [base, state]) {
        const element = doc.elements.get(id);
        if (element !== undefined) bands.add(element.band);
      }
    }
    step(sweepSplices(state, bands));
    const splices = log.result();
    this.moveLeft(splices);
    this.commit(state, origin, touched, record, extra, fromAct);
    return splices;
  }

  /** Whether nobody else has changed the element since the act; its words are asked for apart. */
  private isMine(id: string, act: Act, part: "element" | "words"): boolean {
    return (this.others[part].get(id) ?? 0) <= act.at;
  }

  /**
   * Takes back what the act did, wherever it is still this person's: an element is put back as a whole or left alone, words
   * letter by letter, rows only while they are empty, and what belongs to the whole page last, when it is clear what is left on it.
   */
  private reverse(from: Act[], to: Act[]): readonly TextSplice[] {
    const act = from.pop();
    if (act === undefined) return [];
    /** What was put back where it had been. */
    const back: PageElement[] = [];
    return this.run(
      [
        (state) => restoreBands(state, act.removedBands, act.bandsBefore, this.context),
        (state) => {
          const elements: PageElement[] = [];
          for (const [id, { before, after }] of act.elements) {
            const now = state.doc.elements.get(id);
            if (before === undefined || after === undefined || now === undefined) continue;
            if (before.rev === after.rev || !this.isMine(id, act, "element")) continue;
            const [was, is] = [wordsOf(before), wordsOf(now)];
            if (was !== null && was !== wordsOf(after)) continue;
            elements.push(is === null ? before : ({ ...before, html: is } as PageElement));
            back.push(before);
          }
          return opSplices(state, { kind: "replace", elements }, this.context);
        },
        ...[...act.elements].map(([id, { before, after }]) => (state: PageState) => {
          const now = state.doc.elements.get(id);
          if (before?.type !== "text" || after?.type !== "text" || now?.type !== "text") return [];
          const html = this.wordsWithout(id, act, before.html, after.html, now.html);
          if (html === null) return [];
          // Look and words of one act go back together or not at all. Words alone leave the box where somebody put it.
          const looks = before.rev !== after.rev;
          if (looks && !this.isMine(id, act, "element")) return [];
          const op: PageOp = looks
            ? { kind: "replace", elements: [{ ...before, html }] }
            : { kind: "text", id, html };
          const splices = opSplices(state, op, this.context);
          if (!saysExactly(state, splices, id, html)) return [];
          if (looks) back.push(before);
          return splices;
        }),
        (state) => {
          const elements: PageElement[] = [];
          for (const [id, { before, after }] of act.elements) {
            if (before === undefined || after !== undefined || state.doc.elements.has(id)) continue;
            // Removed here, and changed or removed by somebody else as well: that is not mine to bring back.
            if (this.isMine(id, act, "element")) elements.push(withRev(before, before.rev + 1));
          }
          back.push(...elements);
          return opSplices(state, { kind: "add", elements }, this.context);
        },
        (state) => {
          const ids: string[] = [];
          for (const [id, { before, after }] of act.elements) {
            if (before !== undefined || after === undefined) continue;
            // Moved, changed or written into by somebody since: it is their work too.
            if (this.isMine(id, act, "element") && this.isMine(id, act, "words")) ids.push(id);
          }
          return opSplices(state, { kind: "remove", ids }, this.context);
        },
        (state) => opSplices(state, { kind: "close", bands: [...act.addedBands] }, this.context),
        (state) =>
          opSplices(
            state,
            { kind: "meta", meta: this.metaBack(act, state.doc, back) },
            this.context,
          ),
      ],
      "undo",
      (done) => to.push(done),
      undefined,
      act,
    );
  }

  /** The words of a box without what the act did to them; `null` when it did nothing, or when that cannot be told any more. */
  private wordsWithout(
    id: string,
    act: Act,
    before: string,
    after: string,
    now: string,
  ): string | null {
    if (before === after) return null;
    return wordsBack(before, after, now, (low, high, inside) =>
      this.isTouched(id, act, low, high, inside),
    );
  }

  /** Whether somebody else has touched these letters of a box since the act, or, but for `inside`, a place beside them. */
  private isTouched(id: string, act: Act, low: number, high: number, inside: boolean): boolean {
    const marks = this.others.letters.get(id);
    if (marks === undefined) return false;
    return (
      marks.gaps
        .slice(inside ? low + 1 : low, inside ? high : high + 1)
        .some((at) => at > act.at) || marks.letters.slice(low, high).some((at) => at > act.at)
    );
  }

  /**
   * Template and width as they were, each only if nobody changed it since, and the width only if nothing on the page needs the
   * present one. If what came `back` needs the wide page it stood on, the page is wide again, whoever made it narrow.
   */
  private metaBack(act: Act, doc: PageDoc, back: readonly PageElement[]): Partial<PageMeta> {
    const { metaBefore, metaAfter } = act;
    const mine = (key: "template" | "width") =>
      metaBefore[key] !== metaAfter[key] && (this.others.meta.get(key) ?? 0) <= act.at;
    const { width } = metaBefore;
    const present = doc.meta.width;
    const needed =
      width < present &&
      [...doc.elements.values()].some((element) => {
        if (!isOver(element, width)) return false;
        const old = act.over.get(element.id);
        return old === undefined || !sameLook(old, element, width);
      });
    const wanted = present < width && back.some((element) => isOver(element, present));
    return {
      ...(mine("template") ? { template: metaBefore.template } : {}),
      ...((mine("width") && !needed) || wanted ? { width } : {}),
    };
  }

  /** Notes which letters are typed here. */
  private noteTyping(
    before: PageDoc,
    after: PageDoc,
    changed: ReadonlySet<string>,
    isHere: boolean,
    fromAct?: Act,
  ): void {
    if (isHere || fromAct !== undefined) this.typing += 1;
    for (const id of changed) {
      const [was, is] = [wordsOf(before.elements.get(id)), wordsOf(after.elements.get(id))];
      const own = this.own.get(id);
      if (is === null) this.own.delete(id);
      else if (was !== is) {
        if (fromAct !== undefined) {
          const known = own ?? (was === null ? undefined : typedOn(undefined, was, 0));
          const next = restoredOn(
            known,
            is,
            fromAct.own.get(id),
            wordsOf(fromAct.elements.get(id)?.after),
            this.typing,
          );
          if (own !== undefined || next.typed.some((t) => t > 0)) this.own.set(id, next);
        } else if (isHere || own !== undefined) {
          const known = own ?? (was === null ? undefined : typedOn(undefined, was, 0));
          this.own.set(id, typedOn(known, is, isHere ? this.typing : 0));
        }
      }
    }
  }

  /** Notes what somebody else did, so that no undo of this person takes it away. */
  private noteOthers(before: PageDoc, after: PageDoc, changed: ReadonlySet<string>): void {
    this.clock += 1;
    const { element, words, letters, meta } = this.others;
    const width = Math.min(before.meta.width, after.meta.width);
    const here = new Set(after.bands.map((band) => band.id));
    for (const id of changed) {
      const [old, now] = [before.elements.get(id), after.elements.get(id)];
      const [was, is] = [wordsOf(old), wordsOf(now)];
      if (was !== is) words.set(id, this.clock);
      if (is !== null && was !== is) {
        // A box that comes from others is theirs to the last letter.
        letters.set(id, touchedBy(was ?? "", is, letters.get(id), this.clock));
      }
      const same =
        old !== undefined &&
        now !== undefined &&
        old.rev === now.rev &&
        // A band closed under an element is no move of the element.
        (old.band === now.band || !here.has(old.band)) &&
        sameLook(old, now, width);
      if (!same) element.set(id, this.clock);
    }
    for (const key of ["template", "width"] as const) {
      if (before.meta[key] !== after.meta[key]) meta.set(key, this.clock);
    }
  }

  /** Makes `next` the page. All that is to be remembered of it is written down before anybody hears of it. */
  private commit(
    next: PageState,
    origin: PageChange["origin"],
    touched: Touched,
    record: ((act: Act) => void) | null,
    extra?: Pick<PageChange, "moved" | "taken">,
    fromAct?: Act,
  ): void {
    const { doc } = this.state;
    const bandsChanged = doc.bands !== next.doc.bands;
    if (bandsChanged) {
      const here = new Set(next.doc.bands.map((band) => band.id));
      doc.bands.forEach((band, i) => {
        if (!here.has(band.id)) this.goneBands.set(band.id, doc.bands[i - 1]?.id ?? null);
      });
      for (const id of here) this.goneBands.delete(id);
    }
    this.state = next;
    // With other bands an element can stand in another one although its line is the same; so with another width.
    const local = !bandsChanged && doc.meta.width === next.doc.meta.width;
    const changed = changedIds(doc, next.doc, local ? touched : null);
    const ownBefore = record === null ? null : new Map(this.own);
    this.noteTyping(doc, next.doc, changed, origin === "local", fromAct);
    if (record === null) this.noteOthers(doc, next.doc, changed);
    else {
      for (const [id, marks] of this.others.letters) {
        const [was, is] = [wordsOf(doc.elements.get(id)), wordsOf(next.doc.elements.get(id))];
        if (was === null || is === null || was === is || !changed.has(id)) continue;
        this.others.letters.set(id, touchedBy(was, is, marks, null));
      }
      record(actBetween(doc, next.doc, changed, this.clock, ownBefore ?? this.own));
    }
    if (this.listeners.size === 0) return;
    const change = { doc: next.doc, touched: changed, bandsChanged, origin, ...extra };
    this.untold.push({ change, to: [...this.listeners] });
    this.tell();
  }

  private tell(): void {
    if (this.telling) return;
    this.telling = true;
    const failed: unknown[] = [];
    for (let next = this.untold.shift(); next !== undefined; next = this.untold.shift()) {
      for (const listener of next.to) {
        // It may have stopped listening while an earlier change was told.
        if (!this.listeners.has(listener)) continue;
        try {
          listener(next.change);
        } catch (error) {
          // The others still have to hear of it, or they would show another page.
          failed.push(error);
        }
      }
    }
    this.telling = false;
    if (failed.length > 0) throw failed[0];
  }
}

export function createPageModel(text: string, options: PageModelOptions = {}): PageModel {
  return new Model(text, options);
}
