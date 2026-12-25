/**
 * The open page (KB/AD-2, KB/AD-9): its text and its model, always equal. The model is read from the text and
 * from nothing else, so everybody with the same text sees the same page; an act changes the text and the lines it
 * touched are read again.
 */
import {
  assemble,
  type Line,
  newElementId,
  readLine,
  readLines,
  sameNumbers,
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
  samePlace,
  type Touched,
  touch,
} from "./ops";
import { htmlTokens } from "./sanitize";
import type {
  Band,
  PageChange,
  PageDoc,
  PageElement,
  PageMeta,
  PageModel,
  PageOp,
  TextSplice,
} from "./types";
import { carryOver } from "./words";

export { newElementId } from "./format";

/** Acts a person can take back. */
const MAX_UNDO = 1000;

/** What one act of this person changed. */
interface Act {
  readonly elements: ReadonlyMap<
    string,
    { readonly before: PageElement | undefined; readonly after: PageElement | undefined }
  >;
  readonly addedBands: ReadonlySet<string>;
  readonly removedBands: ReadonlySet<string>;
  readonly bandsBefore: readonly Band[];
  readonly metaBefore: PageMeta;
  readonly metaAfter: PageMeta;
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

function actBetween(before: PageDoc, after: PageDoc, changed: ReadonlySet<string>): Act {
  const elements = new Map(
    [...changed].map((id) => [
      id,
      { before: before.elements.get(id), after: after.elements.get(id) },
    ]),
  );
  return {
    elements,
    addedBands: missing(after.bands, before.bands),
    removedBands: missing(before.bands, after.bands),
    bandsBefore: before.bands,
    metaBefore: before.meta,
    metaAfter: after.meta,
  };
}

/**
 * The element with what I did to it taken back. Whatever somebody changed after me stays as they left it.
 * `null` when nothing of mine is left to take back.
 */
function takeBack(before: PageElement, after: PageElement, now: PageElement): PageElement | null {
  let next = now;
  if (!samePlace(before, after) && samePlace(now, after)) {
    next = { ...next, band: before.band, x: before.x, y: before.y };
  }
  if (before.type === "stroke" && after.type === "stroke" && next.type === "stroke") {
    if (before.ink !== after.ink && next.ink === after.ink) next = { ...next, ink: before.ink };
    if (before.width !== after.width && next.width === after.width)
      next = { ...next, width: before.width };
    if (before.kind !== after.kind && next.kind === after.kind)
      next = { ...next, kind: before.kind };
    const reshaped =
      !sameNumbers(before.points, after.points) || !sameNumbers(before.pressure, after.pressure);
    if (
      reshaped &&
      sameNumbers(next.points, after.points) &&
      sameNumbers(next.pressure, after.pressure)
    ) {
      next = { ...next, points: before.points, pressure: before.pressure };
    }
  } else if (before.type === "image" && after.type === "image" && next.type === "image") {
    if (
      (before.w !== after.w || before.h !== after.h) &&
      next.w === after.w &&
      next.h === after.h
    ) {
      next = { ...next, w: before.w, h: before.h };
    }
    if (before.src !== after.src && next.src === after.src) next = { ...next, src: before.src };
    if (before.alt !== after.alt && next.alt === after.alt) next = { ...next, alt: before.alt };
  } else if (before.type === "text" && after.type === "text" && next.type === "text") {
    if (before.w !== after.w && next.w === after.w) next = { ...next, w: before.w };
    if (before.ink !== after.ink && next.ink === after.ink) next = { ...next, ink: before.ink };
    if (before.size !== after.size && next.size === after.size)
      next = { ...next, size: before.size };
    if (before.html !== after.html) {
      const mine = htmlTokens(before.html);
      const html = carryOver(htmlTokens(after.html), mine, htmlTokens(next.html)).join("");
      next = { ...next, html };
    }
  }
  return next === now ? null : next;
}

class Model implements PageModel {
  private state: PageState;
  /** Ids of the elements the last commit changed. */
  private changed: ReadonlySet<string> = new Set();
  private undoActs: Act[] = [];
  private redoActs: Act[] = [];
  private readonly listeners = new Set<(change: PageChange) => void>();
  private readonly goneBands = new Map<string, string | null>();
  private readonly context: OpContext;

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
    const before = this.state.doc;
    const splices = this.run(
      ops.map((it) => (state: PageState) => opSplices(state, it, this.context)),
      "local",
    );
    if (splices.length > 0) {
      this.undoActs.push(actBetween(before, this.state.doc, this.changed));
      if (this.undoActs.length > MAX_UNDO) this.undoActs.shift();
      this.redoActs = [];
    }
    return splices;
  }

  undo(): readonly TextSplice[] {
    return this.reverse(this.undoActs, this.redoActs);
  }

  redo(): readonly TextSplice[] {
    return this.reverse(this.redoActs, this.undoActs);
  }

  acceptRemote(nextText: string): void {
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
    this.commit({ text: nextText, lines: next, doc: assemble(next, doc) }, "remote", touched);
  }

  subscribe(listener: (change: PageChange) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /** Runs steps one after another and tells them as one change. */
  private run(
    steps: readonly ((state: PageState) => TextSplice[])[],
    origin: PageChange["origin"],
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
      step(make(state));
      changed = state !== prepared;
    }
    if (!changed || state.text === base.text) return [];
    this.commit(state, origin, touched);
    return log.result();
  }

  private reverse(from: Act[], to: Act[]): readonly TextSplice[] {
    const act = from.pop();
    if (act === undefined) return [];
    const before = this.state.doc;
    const splices = this.run(
      [
        (state) => restoreBands(state, act.removedBands, act.bandsBefore, this.context),
        (state) => {
          const elements: PageElement[] = [];
          for (const [id, change] of act.elements) {
            if (change.before === undefined || change.after === undefined) continue;
            const now = state.doc.elements.get(id);
            const next = now === undefined ? null : takeBack(change.before, change.after, now);
            if (next !== null) elements.push(next);
          }
          return opSplices(state, { kind: "replace", elements }, this.context);
        },
        (state) => {
          const elements: PageElement[] = [];
          for (const [id, { before: old, after }] of act.elements) {
            if (old === undefined || after !== undefined || state.doc.elements.has(id)) continue;
            elements.push(withRev(old, old.rev + 1));
          }
          return opSplices(state, { kind: "add", elements }, this.context);
        },
        (state) => {
          const ids: string[] = [];
          for (const [id, { before: old, after }] of act.elements) {
            const now = state.doc.elements.get(id);
            if (old !== undefined || after === undefined || now === undefined) continue;
            // Changed by somebody since: it is their work too.
            if (sameContent(now, after) && now.x === after.x && now.y === after.y) ids.push(id);
          }
          return opSplices(state, { kind: "remove", ids }, this.context);
        },
        (state) => opSplices(state, { kind: "close", bands: [...act.addedBands] }, this.context),
        (state) => {
          const { metaBefore, metaAfter } = act;
          const now = state.doc.meta;
          const back = <K extends keyof PageMeta>(key: K): PageMeta[K] =>
            metaBefore[key] !== metaAfter[key] && now[key] === metaAfter[key]
              ? metaBefore[key]
              : now[key];
          const meta = { title: back("title"), template: back("template"), width: back("width") };
          return opSplices(state, { kind: "meta", meta }, this.context);
        },
      ],
      "undo",
    );
    if (splices.length > 0) to.push(actBetween(before, this.state.doc, this.changed));
    return splices;
  }

  private commit(next: PageState, origin: PageChange["origin"], touched: Touched): void {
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
    this.changed = changedIds(doc, next.doc, local ? touched : null);
    if (this.listeners.size === 0) return;
    const change = { doc: next.doc, touched: this.changed, bandsChanged, origin };
    for (const listener of [...this.listeners]) listener(change);
  }
}

export function createPageModel(text: string, options: PageModelOptions = {}): PageModel {
  return new Model(text, options);
}
