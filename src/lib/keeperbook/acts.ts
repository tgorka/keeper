/**
 * What a person did to a page, element by element, so that it can be done again over any other text of
 * it (KB/AD-2, KB/AD-9): the file somebody else wrote meanwhile, the live text, a page found after a crash. An act
 * names what it changed by the page's own identity (`format.ts`), with the element before and after; nothing here compares
 * two texts, so what an act did not touch stays letter for letter as it is there.
 *
 * Doing an act twice does it once: an element that is there is not added again, words that are there are not typed
 * again. That is what makes it safe to send what may have arrived already.
 */
import { assemble, joinWords, readLine, readLines, withRev, writeElement } from "./format";
import {
  type OpContext,
  opSplices,
  type PageState,
  patch,
  restoreBands,
  sameContent,
  samePlace,
  takeBack,
} from "./ops";
import { newElementId } from "./page-model";
import { htmlTokens } from "./sanitize";
import type { PageDoc, PageElement, PageMeta, PageOp, TextSplice } from "./types";
import { carryOver, diffTokens } from "./words";

/** An element as it stood: its line and the band that held it. */
export interface Stood {
  readonly band: string;
  readonly line: string;
}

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
}

const stood = (element: PageElement | undefined): Stood | null =>
  element === undefined ? null : { band: element.band, line: writeElement(element) };

/** What turned `before` into `after`; `touched` are the only elements that can differ, when known. */
export function actBetween(
  before: PageDoc,
  after: PageDoc,
  touched: Iterable<string> | null,
): PageAct {
  const elements = [];
  for (const id of new Set(touched ?? [...before.elements.keys(), ...after.elements.keys()])) {
    const [was, is] = [before.elements.get(id), after.elements.get(id)];
    if (was !== is) elements.push({ id, before: stood(was), after: stood(is) });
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
  return act;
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

/** The words of `after`, but for what of them `now` has already where it was typed. */
function untyped(before: readonly string[], after: readonly string[], now: readonly string[]) {
  const theirs = diffTokens(before, now);
  const left: string[] = [];
  let at = 0;
  for (const { from, to, insert } of diffTokens(before, after)) {
    left.push(...before.slice(at, from));
    const typed = insert.join("");
    const there = theirs.some(
      (one) => one.from <= to && one.to >= from && one.insert.join("").includes(typed),
    );
    if (!there) left.push(...insert);
    at = to;
  }
  left.push(...before.slice(at));
  return left;
}

/** One act on one element, done again on it as it is `now`. */
function again(
  before: PageElement | null,
  after: PageElement | null,
  now: PageElement | null,
  mayBeThere: boolean,
): PageElement | null {
  if (before === null) return now ?? after;
  if (after === null) {
    // Changed by somebody since: it is their work too, and stays.
    if (now === null || now.rev > before.rev) return now;
    return samePlace(now, before) && sameContent(now, before) ? null : now;
  }
  // Somebody took away what I changed: a change beats a removal.
  if (now === null) return after;
  let [from, to] = [before, after];
  if (from.type === "text" && to.type === "text" && now.type === "text") {
    const [was, mine, theirs] = [from.html, to.html, now.html].map(htmlTokens);
    // The words by themselves, the rest of the box as any other element.
    const wanted = mayBeThere ? untyped(was, mine, theirs) : mine;
    const html = carryOver(was, wanted, theirs).join("");
    now = { ...now, html };
    from = { ...from, html };
    to = { ...to, html };
  }
  return takeBack(to, from, now) ?? now;
}

export interface Replay {
  /** The rows as they last stood here: where an element goes whose row is gone. */
  readonly rows?: readonly string[];
  /** The text may hold some of the acts already. */
  readonly mayBeThere?: (index: number) => boolean;
}

/** Does `acts` again on the page `text`, one after another. */
export function replay(text: string, acts: readonly PageAct[], how: Replay = {}): string {
  if (acts.length === 0) return text;
  const lines = readLines(text);
  const start: PageState = { text, lines, doc: assemble(lines, null) };
  const orders = [how.rows, ...acts.map((act) => act.rows?.order)];
  const context: OpContext = { newId: newElementId, goneBands: above(orders) };

  const now = new Map<string, PageElement | null>();
  const added = new Set<string>();
  const removed = new Set<string>();
  let order: readonly string[] = [];
  let meta = start.doc.meta;
  acts.forEach((act, index) => {
    const mayBeThere = how.mayBeThere?.(index) ?? true;
    for (const { id, before, after } of act.elements) {
      const known = now.get(id);
      const present = known === undefined ? (start.doc.elements.get(id) ?? null) : known;
      now.set(id, again(read(before), read(after), present, mayBeThere));
    }
    if (act.rows !== undefined) {
      order = act.rows.order;
      for (const id of act.rows.added) {
        added.add(id);
        removed.delete(id);
      }
      for (const id of act.rows.removed) {
        removed.add(id);
        added.delete(id);
      }
    }
    if (act.meta !== undefined) meta = carriedMeta(act.meta.before, act.meta.after, meta);
  });

  const [fresh, changed, gone]: [PageElement[], PageElement[], string[]] = [[], [], []];
  for (const [id, element] of now) {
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

/**
 * The page `text` with everything `shown` has beside it, where nobody can tell which of the two is the
 * newer: a file while its live text ran ahead, or a live text that has not taken a file's change in yet.
 * What only one of them holds stays, since a stroke too many is erased and one too few is gone.
 */
export function together(text: string, shown: string): string {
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
      fresh.push(mine);
      continue;
    }
    const newer = mine.rev > theirs.rev ? mine : theirs;
    if (mine.type === "text" && theirs.type === "text" && mine.html !== theirs.html) {
      const html = joinWords(theirs.html, [mine.html], []);
      changed.push(Object.assign(withRev(newer, newer.rev), { html }));
    } else if (newer === mine) changed.push(mine);
  }
  const step = (splices: TextSplice[]) => {
    state = patch(state, splices);
  };
  step(restoreBands(state, new Set(rows), other.bands, context));
  if (changed.length > 0) {
    step(opSplices(state, { kind: "replace", elements: changed }, context));
  }
  if (fresh.length > 0) step(opSplices(state, { kind: "add", elements: fresh }, context));
  return state.text;
}
