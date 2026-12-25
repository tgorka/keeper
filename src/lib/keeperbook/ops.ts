/**
 * What each act does to the page's text (KB/AD-2, KB/AD-3): the smallest splices over whole lines. An element is
 * put in as one unbroken line and never moved by rewriting its neighbours; only the words of a text box are changed
 * inside their line.
 */
import {
  assemble,
  boxLetters,
  CLOSING,
  COPY,
  HUSK,
  keepUnmodelled,
  type Line,
  type LineToken,
  NO_BAND,
  type Range,
  readLine,
  sameNumbers,
  splitLines,
  withRev,
  writeAttributes,
  writeBand,
  writeBox,
  writeElement,
  writeMain,
  writeTitle,
} from "./format";
import { htmlTokens, safeImageSrc, sanitizeHtml } from "./sanitize";
import {
  BAND_HEIGHT,
  type Band,
  type PageDoc,
  type PageElement,
  type PageMeta,
  type PageOp,
  type TextSplice,
} from "./types";
import { carryOver, diffTokens } from "./words";

/** A text and the page read from it. */
export interface PageState {
  readonly text: string;
  readonly lines: readonly Line[];
  readonly doc: PageDoc;
}

/** Ids on lines that came or went: only these can have changed while the bands are the same. */
export type Touched = Set<string>;

export function touch(touched: Touched, lines: Iterable<Line>): void {
  for (const line of lines) {
    for (const token of line.tokens) {
      if (token.t === "element" || token.t === "husk") touched.add(token.id);
    }
  }
}

export interface OpContext {
  readonly newId: () => string;
  /** Band above a band that is no longer there, as this window last saw it. */
  readonly goneBands: ReadonlyMap<string, string | null>;
}

// ---------------------------------------------------------------------------
// Splices
// ---------------------------------------------------------------------------

function tidy(splices: readonly TextSplice[]): TextSplice[] {
  const sorted = splices
    .filter((it) => it.from < it.to || it.insert !== "")
    .map((it, i) => ({ it, i }))
    // At one place what is put in comes before what is taken out behind it.
    .sort((a, b) => a.it.from - b.it.from || a.it.to - b.it.to || a.i - b.i);
  const out: { from: number; to: number; insert: string }[] = [];
  for (const { it } of sorted) {
    const last = out[out.length - 1];
    if (last !== undefined && it.from <= last.to) {
      last.to = Math.max(last.to, it.to);
      last.insert += it.insert;
    } else {
      out.push({ ...it });
    }
  }
  return out;
}

export function lineStarts(lines: readonly Line[]): number[] {
  const starts = new Array<number>(lines.length + 1);
  let at = 0;
  for (let i = 0; i < lines.length; i += 1) {
    starts[i] = at;
    at += lines[i].text.length;
  }
  starts[lines.length] = at;
  return starts;
}

/** Index of the line that holds offset `at`; the last line for the end of the text. */
export function lineAt(starts: readonly number[], at: number): number {
  let low = 0;
  let high = starts.length - 2;
  while (low < high) {
    const mid = (low + high + 1) >> 1;
    if (starts[mid] <= at) low = mid;
    else high = mid - 1;
  }
  return Math.max(0, low);
}

/** Applies sorted splices and reads anew only the lines they touch. */
export function patch(
  state: PageState,
  splices: readonly TextSplice[],
  touched: Touched = new Set(),
): PageState {
  if (splices.length === 0) return state;
  const { text, lines } = state;
  const starts = lineStarts(lines);
  const pieces: string[] = [];
  const next: Line[] = [];
  let doneText = 0;
  let doneLines = 0;
  for (let i = 0; i < splices.length; ) {
    const first = lineAt(starts, splices[i].from);
    let from = starts[first];
    let changed = "";
    let last = first;
    let at = from;
    for (; i < splices.length; i += 1) {
      const splice = splices[i];
      if (changed !== "" || at !== from) {
        if (splice.from >= starts[last + 1]) break;
      }
      changed += text.slice(at, splice.from) + splice.insert;
      at = splice.to;
      last = Math.max(last, lineAt(starts, Math.max(splice.from, splice.to - 1)));
      // A line that lost its break runs into the one below.
      const open = splice.to === starts[last + 1] && !changed.endsWith("\n") && changed !== "";
      if (open && last + 1 < lines.length) last += 1;
    }
    changed += text.slice(at, starts[last + 1]);
    from = starts[first];
    pieces.push(text.slice(doneText, from), changed);
    for (let k = doneLines; k < first; k += 1) next.push(lines[k]);
    const fresh = splitLines(changed).map(readLine);
    for (const line of fresh) next.push(line);
    touch(touched, fresh);
    touch(touched, lines.slice(first, last + 1));
    doneText = starts[last + 1];
    doneLines = last + 1;
  }
  pieces.push(text.slice(doneText));
  for (let k = doneLines; k < lines.length; k += 1) next.push(lines[k]);
  return { text: pieces.join(""), lines: next, doc: assemble(next, state.doc) };
}

type Piece = string | Range;

/** Several steps one after another, told as one set of splices of the text before the first. */
export class SpliceLog {
  private pieces: Piece[];
  private readonly length: number;

  constructor(length: number) {
    this.length = length;
    this.pieces = length === 0 ? [] : [[0, length]];
  }

  add(splices: readonly TextSplice[]): void {
    const next: Piece[] = [];
    let index = 0;
    let used = 0;
    let at = 0;
    const size = (piece: Piece) => (typeof piece === "string" ? piece.length : piece[1] - piece[0]);
    const move = (to: number, keep: boolean) => {
      while (at < to && index < this.pieces.length) {
        const piece = this.pieces[index];
        const take = Math.min(to - at, size(piece) - used);
        if (keep) {
          next.push(
            typeof piece === "string"
              ? piece.slice(used, used + take)
              : [piece[0] + used, piece[0] + used + take],
          );
        }
        at += take;
        used += take;
        if (used === size(piece)) {
          index += 1;
          used = 0;
        }
      }
    };
    for (const splice of splices) {
      move(splice.from, true);
      if (splice.insert !== "") next.push(splice.insert);
      move(splice.to, false);
    }
    move(Number.POSITIVE_INFINITY, true);
    this.pieces = next;
  }

  result(): TextSplice[] {
    const out: TextSplice[] = [];
    let at = 0;
    let insert = "";
    const put = (to: number) => {
      if (to > at || insert !== "") out.push({ from: at, to, insert });
      insert = "";
    };
    for (const piece of this.pieces) {
      if (typeof piece === "string") {
        insert += piece;
        continue;
      }
      put(piece[0]);
      at = piece[1];
    }
    put(this.length);
    return out;
  }
}

// ---------------------------------------------------------------------------
// Places
// ---------------------------------------------------------------------------

interface Place {
  readonly line: number;
  readonly token: LineToken;
}

function placesOf(state: PageState, ids: ReadonlySet<string>): Map<string, Place[]> {
  const out = new Map<string, Place[]>();
  state.lines.forEach((line, i) => {
    for (const token of line.tokens) {
      if ((token.t !== "element" && token.t !== "husk") || !ids.has(token.id)) continue;
      const all = out.get(token.id);
      if (all === undefined) out.set(token.id, [{ line: i, token }]);
      else all.push({ line: i, token });
    }
  });
  return out;
}

/** Where each band starts and which structural line ends it. */
function bandPlaces(state: PageState): { readonly open: Place; readonly end: Place | null }[] {
  const out: { open: Place; end: Place | null }[] = [];
  state.lines.forEach((line, i) => {
    for (const token of line.tokens) {
      if (token.t !== "open" && token.t !== "close" && token.t !== "end") continue;
      const last = out[out.length - 1];
      if (last !== undefined && last.end === null) last.end = { line: i, token };
      if (token.t === "open") out.push({ open: { line: i, token }, end: null });
    }
  });
  return out;
}

/** Puts whole lines in front of a structural token, or at the end of the file. */
function insertBefore(
  state: PageState,
  starts: readonly number[],
  place: Place | null,
  lines: string,
): TextSplice {
  if (place === null) {
    const at = state.text.length;
    return {
      from: at,
      to: at,
      insert: (state.text.endsWith("\n") || at === 0 ? "" : "\n") + lines,
    };
  }
  const start = starts[place.line];
  if (state.lines[place.line].tokens[0] === place.token)
    return { from: start, to: start, insert: lines };
  const at = start + place.token.from;
  return { from: at, to: at, insert: `\n${lines}` };
}

/** Puts an element's line at the end of its band. */
function insertIntoBand(
  state: PageState,
  starts: readonly number[],
  band: { readonly end: Place | null },
  lines: string,
): TextSplice {
  const { end } = band;
  const sound =
    end !== null &&
    end.token.t === "close" &&
    state.lines[end.line].text.startsWith("</section", end.token.from);
  return insertBefore(state, starts, end, sound ? lines : lines + CLOSING);
}

/** Takes a token out: with its whole line when nothing else of worth stands on it. Loose words stay behind. */
function cut(state: PageState, starts: readonly number[], place: Place, insert = ""): TextSplice[] {
  const line = state.lines[place.line];
  const start = starts[place.line];
  const { token } = place;
  const around = line.text.slice(0, token.from) + line.text.slice(token.to);
  if (line.tokens.length === 1 && !line.unread && !/[<>]/.test(around)) {
    return [{ from: start, to: start + line.text.length, insert }];
  }
  return [
    { from: start, to: start, insert },
    { from: start + token.from, to: start + token.to, insert: "" },
  ];
}

// ---------------------------------------------------------------------------
// Elements
// ---------------------------------------------------------------------------

const tenth = (value: number) => (Number.isFinite(value) ? Math.round(value * 10) / 10 + 0 : 0);

/** The element as the file can say it, in the band where it begins. `null` when it cannot be said. */
function settle(state: PageState, element: PageElement, context: OpContext): PageElement | null {
  const { bands } = state.doc;
  let index = bands.findIndex((band) => band.id === element.band);
  let y = element.y;
  if (index < 0) {
    // Its band was closed: what stood below has moved up into its place.
    let above = context.goneBands.get(element.band);
    while (typeof above === "string" && !bands.some((band) => band.id === above)) {
      above = context.goneBands.get(above);
    }
    index = typeof above === "string" ? bands.findIndex((band) => band.id === above) + 1 : 0;
  }
  let x = tenth(element.x);
  let shaped: PageElement = element;
  if (element.type === "stroke") {
    const count = Math.floor(element.points.length / 2) * 2;
    if (count === 0 || !element.points.every(Number.isFinite)) return null;
    const dx = Math.round(element.points[0]);
    const dy = Math.round(element.points[1]);
    x = tenth(element.x + dx / 10);
    y += dy / 10;
    shaped = {
      ...element,
      points: element.points
        .slice(0, count)
        .map((value, i) => Math.round(value) - (i % 2 === 0 ? dx : dy) + 0),
    };
  } else if (element.type === "image") {
    if (safeImageSrc(element.src) === null) return null;
  } else {
    shaped = { ...element, html: sanitizeHtml(element.html) };
  }
  const level = tenth(index * BAND_HEIGHT + y);
  const home = Math.min(bands.length - 1, Math.max(0, Math.floor(level / BAND_HEIGHT)));
  const next = { ...shaped, x, y: tenth(level - home * BAND_HEIGHT), band: bands[home].id };
  keepUnmodelled(element, next);
  return next;
}

const position = (element: PageElement) => `${element.band} ${element.x} ${element.y}`;

/** Splices that give an element on the page the look and place of `next`; the words of a box stay as they are. */
function changeElement(
  state: PageState,
  starts: readonly number[],
  bands: ReturnType<typeof bandPlaces>,
  places: readonly Place[],
  current: PageElement,
  next: PageElement,
  context: OpContext,
): TextSplice[] {
  const mine = places.find(
    ({ token }) => token.t === "element" && (token.placed === current || token.joined === current),
  );
  if (mine === undefined || mine.token.t !== "element") return [];
  let rev = current.rev;
  for (const { token } of places) if (token.t === "element") rev = Math.max(rev, token.rev);
  const raised = withRev(next, rev + 1);
  const others = places.filter((place) => place !== mine);
  const into = (line: string) =>
    insertIntoBand(
      state,
      starts,
      bands[state.doc.bands.findIndex((band) => band.id === next.band)],
      line,
    );
  const moved = next.band !== current.band || !insideBand(state, bands, mine, current.band);
  if (raised.type !== "text" || mine.token.element.type !== "text") {
    const copies = others.flatMap((place) => cut(state, starts, place));
    if (moved) return [...cut(state, starts, mine), into(writeElement(raised)), ...copies];
    return [...cut(state, starts, mine, writeElement(raised)), ...copies];
  }
  // Someone may be typing in this box right now, so none of its lines is taken away: the one it moves from becomes a
  // husk that catches their letters, other copies are hidden and keep their words.
  const attributes = ({ line, token }: Place, insert: string): TextSplice[] => {
    if (token.t !== "element") return [];
    const [from, to] = token.attributes;
    const id = token.foreign ? ` id="${token.lineId}"` : "";
    return [{ from: starts[line] + from, to: starts[line] + to, insert: id + insert }];
  };
  const copies = others.flatMap((place) =>
    place.token.t === "element" && !place.token.copy ? attributes(place, COPY) : [],
  );
  if (!moved) return [...attributes(mine, writeAttributes(raised)), ...copies];
  const at = starts[mine.line];
  const line = { ...raised, html: mine.token.element.html };
  keepUnmodelled(raised, line);
  return [
    ...attributes(mine, HUSK),
    ...mine.token.words.map(([from, to]) => ({ from: at + from, to: at + to, insert: "" })),
    into(writeBox(line, lineIdOf(raised.id, context))),
    ...copies,
  ];
}

/** A new line for a box that had one before: nobody can take it for the old one. */
function lineIdOf(id: string, context: OpContext): string {
  return `${id}.${context.newId().slice(0, 6)}`;
}

function insideBand(
  state: PageState,
  bands: ReturnType<typeof bandPlaces>,
  place: Place,
  band: string,
): boolean {
  const home = bands[state.doc.bands.findIndex((it) => it.id === band)];
  if (home === undefined) return false;
  const before = (a: Place, b: Place) =>
    a.line < b.line || (a.line === b.line && a.token.from < b.token.from);
  return before(home.open, place) && (home.end === null || before(place, home.end));
}

/**
 * Turns the words of a box into `html`, letter by letter and each where it stands, also in older copies of the box and
 * in husks. No tag and no entity is cut.
 */
function spellWords(
  state: PageState,
  starts: readonly number[],
  places: readonly Place[],
  current: PageElement,
  html: string,
): TextSplice[] {
  const lines = places.flatMap(({ line, token }) => {
    if (token.t !== "element" && token.t !== "husk") return [];
    const letters: string[] = [];
    const offsets: number[] = [];
    for (const [from, to] of token.words) {
      let at = starts[line] + from;
      for (const letter of htmlTokens(state.lines[line].text.slice(from, to))) {
        letters.push(letter);
        offsets.push(at);
        at += letter.length;
      }
    }
    return [{ line, token, letters, offsets }];
  });
  const own = lines.find(
    ({ token }) => token.t === "element" && (token.placed === current || token.joined === current),
  );
  if (own === undefined || own.token.t !== "element") return [];
  const others = [
    ...lines.filter((it) => it !== own && it.token.t === "element"),
    ...lines.filter((it) => it.token.t === "husk"),
  ];
  const copies = others.filter((it) => it.token.t === "element").length;
  const letters = boxLetters(
    own.letters,
    others.slice(0, copies).map((it) => it.letters),
    others.slice(copies).map((it) => it.letters),
  );
  const { text } = state.lines[own.line];
  const start =
    starts[own.line] + (own.token.words[0]?.[0] ?? text.indexOf(">", own.token.attributes[1]) + 1);
  const out: TextSplice[] = [];
  for (const { from, to, insert } of diffTokens(
    letters.map((it) => it.letter),
    htmlTokens(html),
  )) {
    if (insert.length > 0) {
      let before = from - 1;
      // Behind the letter it follows, wherever that stands.
      while (before >= 0 && letters[before].own < 0 && letters[before].in.length === 0) before -= 1;
      let at = start;
      if (before >= 0) {
        const { own: mine, in: elsewhere, letter } = letters[before];
        const offset =
          mine >= 0 ? own.offsets[mine] : others[elsewhere[0][0]].offsets[elsewhere[0][1]];
        at = offset + letter.length;
      }
      out.push({ from: at, to: at, insert: insert.join("") });
    }
    for (const { letter, own: mine, in: elsewhere } of letters.slice(from, to)) {
      const offsets = elsewhere.map(([line, i]) => others[line].offsets[i]);
      if (mine >= 0) offsets.push(own.offsets[mine]);
      for (const at of offsets) out.push({ from: at, to: at + letter.length, insert: "" });
    }
  }
  return out;
}

function addSplices(
  state: PageState,
  elements: readonly PageElement[],
  context: OpContext,
): TextSplice[] {
  const starts = lineStarts(state.lines);
  const bands = bandPlaces(state);
  const taken = new Set<string>();
  const lines = new Map<string, string>();
  for (const given of elements) {
    const settled = settle(state, given, context);
    if (settled === null) continue;
    let { id } = settled;
    const usable = /^[A-Za-z0-9_-]{1,64}$/;
    while (!usable.test(id) || taken.has(id) || state.doc.elements.has(id)) id = context.newId();
    taken.add(id);
    const rev = Number.isInteger(settled.rev) && settled.rev > 0 ? settled.rev : 1;
    const element = { ...settled, id, rev };
    keepUnmodelled(settled, element);
    // Put back after it was taken away: letters somebody typed into the old line must not find this one half.
    const line =
      element.type === "text" && rev > 1
        ? writeBox(element, lineIdOf(id, context))
        : writeElement(element);
    lines.set(element.band, (lines.get(element.band) ?? "") + line);
  }
  return [...lines].map(([band, text]) =>
    insertIntoBand(state, starts, bands[state.doc.bands.findIndex((it) => it.id === band)], text),
  );
}

function removeSplices(state: PageState, ids: Iterable<string>): TextSplice[] {
  const starts = lineStarts(state.lines);
  const wanted = new Set([...ids].filter((id) => state.doc.elements.has(id)));
  return [...placesOf(state, wanted).values()].flat().flatMap((place) => cut(state, starts, place));
}

function replaceSplices(
  state: PageState,
  elements: readonly PageElement[],
  context: OpContext,
): TextSplice[] {
  const wanted = new Map(elements.map((element) => [element.id, element]));
  const starts = lineStarts(state.lines);
  const bands = bandPlaces(state);
  const places = placesOf(state, new Set(wanted.keys()));
  const out: TextSplice[] = [];
  const texts: [string, string][] = [];
  for (const [id, element] of wanted) {
    const current = state.doc.elements.get(id);
    // Someone removed it meanwhile: it stays removed.
    if (current === undefined || current.type !== element.type) continue;
    keepUnmodelled(current, element);
    let next = settle(state, element, context);
    if (next === null) continue;
    if (next.type === "text" && current.type === "text" && next.html !== current.html) {
      texts.push([id, next.html]);
      const look: PageElement = { ...next, html: current.html };
      keepUnmodelled(next, look);
      next = look;
    }
    const same = withRev(next, current.rev);
    if (next.band === current.band && writeElement(same) === writeElement(current)) continue;
    out.push(...changeElement(state, starts, bands, places.get(id) ?? [], current, next, context));
  }
  if (texts.length === 0) return tidy(out);
  // First where it stands and how it looks, then its words, each where they now are.
  const log = new SpliceLog(state.text.length);
  let now = state;
  const step = (splices: TextSplice[]) => {
    log.add(splices);
    now = patch(now, splices);
  };
  step(tidy(out));
  for (const [id, html] of texts) step(tidy(textSplices(now, id, html)));
  return log.result();
}

function textSplices(state: PageState, id: string, html: string): TextSplice[] {
  const current = state.doc.elements.get(id);
  if (current === undefined || current.type !== "text") return [];
  const words = sanitizeHtml(html);
  if (words === current.html) return [];
  const places = placesOf(state, new Set([id])).get(id) ?? [];
  return spellWords(state, lineStarts(state.lines), places, current, words);
}

// ---------------------------------------------------------------------------
// Bands and the page itself
// ---------------------------------------------------------------------------

function roomSplices(
  state: PageState,
  before: string | null,
  ids: readonly string[],
): TextSplice[] {
  if (ids.length === 0) return [];
  const starts = lineStarts(state.lines);
  const bands = bandPlaces(state);
  const lines = ids.map(writeBand).join("");
  const index = before === null ? -1 : state.doc.bands.findIndex((band) => band.id === before);
  if (index >= 0 && index < bands.length) {
    return [insertBefore(state, starts, bands[index].open, lines)];
  }
  // A band that is gone cannot be found again; room is never made at a place nobody asked for.
  if (before !== null) return [];
  return [insertBefore(state, starts, pageEnd(state), lines)];
}

function pageEnd(state: PageState): Place | null {
  for (let i = state.lines.length - 1; i >= 0; i -= 1) {
    const token = state.lines[i].tokens.find((it) => it.t === "end");
    if (token !== undefined) return { line: i, token };
  }
  return null;
}

/** Only bands with nothing in them, and never the last one of the page. */
function closeSplices(state: PageState, ids: Iterable<string>): TextSplice[] {
  const starts = lineStarts(state.lines);
  const places = bandPlaces(state);
  const occupied = new Set([...state.doc.elements.values()].map((element) => element.band));
  const wanted = new Set(ids);
  const out: TextSplice[] = [];
  let left = state.doc.bands.length;
  state.doc.bands.forEach((band, i) => {
    if (!wanted.has(band.id) || occupied.has(band.id) || left <= 1) return;
    const { open, end } = places[i] ?? {};
    if (open === undefined || end === undefined || end === null || end.token.t !== "close") return;
    for (let k = open.line; k <= end.line; k += 1) {
      const line = state.lines[k];
      // Something keeper cannot read may be somebody's stroke.
      if (line.unread) return;
      if ((k === open.line || k === end.line) && line.tokens.length !== 1) return;
    }
    out.push(...cut(state, starts, open), ...cut(state, starts, end));
    left -= 1;
  });
  return out;
}

/** Puts bands back between those that stood around them in `order`. */
export function restoreBands(
  state: PageState,
  ids: ReadonlySet<string>,
  order: readonly Band[],
  context: OpContext,
): TextSplice[] {
  const here = new Set(state.doc.bands.map((band) => band.id));
  const runs = new Map<string | null, string[]>();
  let run: string[] = [];
  for (const { id } of order) {
    if (here.has(id)) {
      if (run.length > 0) runs.set(id, run);
      run = [];
    } else if (ids.has(id)) {
      run.push(id.includes("~") ? context.newId() : id);
    }
  }
  if (run.length > 0) runs.set(null, run);
  return tidy([...runs].flatMap(([before, all]) => roomSplices(state, before, all)));
}

function metaSplices(state: PageState, change: Partial<PageMeta>): TextSplice[] {
  const { meta } = state.doc;
  const next = { ...meta, ...change };
  const starts = lineStarts(state.lines);
  const marks = (kind: "title" | "main") =>
    state.lines.flatMap((line, i) =>
      line.tokens.filter((token) => token.t === kind).map((token) => ({ line: i, token })),
    );
  const rewrite = (places: readonly Place[], text: string): TextSplice[] =>
    places.flatMap((place, i) => cut(state, starts, place, i === 0 ? text : ""));
  const out: TextSplice[] = [];
  if (next.title !== meta.title) out.push(...rewrite(marks("title"), writeTitle(next.title)));
  if (next.template !== meta.template || next.width !== meta.width) {
    out.push(...rewrite(marks("main"), writeMain(next.template, next.width)));
  }
  return out;
}

/**
 * Takes away what merges left of attributes in the bands somebody has just changed. Words and pieces of a tag stay, and so
 * do attributes on a line of their own inside a tag: another program may write an element over several lines.
 */
export function sweepSplices(state: PageState, bands: ReadonlySet<string>): TextSplice[] {
  const out: TextSplice[] = [];
  let index = -1;
  let start = 0;
  for (const line of state.lines) {
    for (const token of line.tokens) if (token.t === "open") index += 1;
    const band = state.doc.bands[Math.max(0, index)].id;
    if (line.remnants.length > 0 && bands.has(band)) {
      const before = state.text.slice(0, start + line.remnants[0][0]);
      if (before.lastIndexOf("<") <= before.lastIndexOf(">")) {
        let left = line.text;
        for (const [from, to] of [...line.remnants].reverse()) {
          left = left.slice(0, from) + left.slice(to);
          out.push({ from: start + from, to: start + to, insert: "" });
        }
        if (left.trim() === "") out.push({ from: start, to: start + line.text.length, insert: "" });
      }
    }
    start += line.text.length;
  }
  return tidy(out);
}

/** A page without any band gets one, so that there is a place to write. */
export function firstBand(state: PageState, context: OpContext): TextSplice[] {
  if (state.doc.bands[0].id !== NO_BAND) return [];
  const starts = lineStarts(state.lines);
  const line = state.lines.findIndex((it) =>
    it.tokens.some((token) => token.t === "element" || token.t === "husk" || token.t === "end"),
  );
  const place = line < 0 ? null : { line, token: state.lines[line].tokens[0] };
  return [insertBefore(state, starts, place, writeBand(context.newId()))];
}

export function opSplices(state: PageState, op: PageOp, context: OpContext): TextSplice[] {
  switch (op.kind) {
    case "add":
      return tidy(addSplices(state, op.elements, context));
    case "remove":
      return tidy(removeSplices(state, op.ids));
    case "replace":
      return replaceSplices(state, op.elements, context);
    case "text":
      return tidy(textSplices(state, op.id, op.html));
    case "room": {
      const count = Math.min(1000, Math.max(0, Math.floor(op.count)));
      const ids = Array.from({ length: count }, () => context.newId());
      return tidy(roomSplices(state, op.before, ids));
    }
    case "close":
      return tidy(closeSplices(state, op.bands));
    case "meta":
      return tidy(metaSplices(state, op.meta));
  }
}

// ---------------------------------------------------------------------------
// Taking an act back
// ---------------------------------------------------------------------------

export function samePlace(a: PageElement, b: PageElement): boolean {
  return position(a) === position(b);
}

/** Everything of an element but its place and its revision. */
export function sameContent(a: PageElement, b: PageElement): boolean {
  if (a.type === "stroke") {
    return (
      b.type === "stroke" &&
      a.kind === b.kind &&
      a.ink === b.ink &&
      a.width === b.width &&
      sameNumbers(a.points, b.points) &&
      sameNumbers(a.pressure, b.pressure)
    );
  }
  if (a.type === "image") {
    return b.type === "image" && a.w === b.w && a.h === b.h && a.src === b.src && a.alt === b.alt;
  }
  return (
    b.type === "text" && a.w === b.w && a.ink === b.ink && a.size === b.size && a.html === b.html
  );
}

/**
 * The element with what I did to it taken back. Whatever somebody changed after me stays as they left it.
 * `null` when nothing of mine is left to take back.
 */
export function takeBack(
  before: PageElement,
  after: PageElement,
  now: PageElement,
): PageElement | null {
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
