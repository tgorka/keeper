/**
 * The page's file (docs/keeperbook.md): how each element is written on one line, and how a file is
 * read back, also one that a merge has mixed up (KB/AD-2, KB/AD-14). Everything a page shows follows from its text alone, so
 * two people with the same text see the same page.
 */
import { saysPage } from "./page-name";
import { isInk, PAGE_STYLE, WIDTH_CLASSES } from "./page-style";
import {
  decodeText,
  escapeAttribute,
  escapeText,
  htmlTokens,
  plainWords,
  safeImageSrc,
  sanitizeHtml,
} from "./sanitize";
import { decodePath, decodePressure, encodePath, encodePressure } from "./stroke-codec";
import { isTemplate } from "./templates";
import {
  BAND_HEIGHT,
  type Band,
  BOARD_WIDTH,
  type ImageElement,
  type InkName,
  NEW_PAGE_BANDS,
  PAGE_WIDTH,
  type PageDoc,
  type PageElement,
  type PageMeta,
  type PageTemplate,
  type StrokeElement,
  type StrokeKind,
  type TextElement,
} from "./types";
import { diffTokens } from "./words";

// ---------------------------------------------------------------------------
// Tokens of a line
// ---------------------------------------------------------------------------

/** An element as found on a line. `from`..`to` is its place in the line. */
export interface Found {
  readonly t: "element";
  readonly from: number;
  readonly to: number;
  readonly id: string;
  readonly rev: number;
  /** The element with `band: ""`; the band follows from the lines above. */
  readonly element: PageElement;
  /** For a text box: what stands in its opening tag behind the id, and its words as they stand in the line. */
  readonly attributes: Range;
  /** Written by somebody else: the id is among the attributes, and they are written anew with it. */
  readonly foreign: boolean;
  readonly words: readonly Range[];
  readonly closed: boolean;
  /** A text box: the id of its line, which is the element's id and, once it has moved, a part of its own. */
  readonly lineId: string;
  /** An older copy of a text box, not shown; words that only it holds still count. */
  readonly copy: boolean;
  /** The same element with its band, kept so that what did not change stays the same object. */
  placed: PageElement | null;
  /** The same for a box whose words come from more than one line. */
  joined: PageElement | null;
}

/**
 * What a text box leaves behind when it goes from its line: letters typed there meanwhile land in it. They are part of the box
 * wherever that is now; where there is no such box any more, the husk is one itself, with the look and place it still has.
 */
export interface Husk {
  readonly t: "husk";
  readonly from: number;
  readonly to: number;
  readonly id: string;
  readonly lineId: string;
  readonly attributes: Range;
  readonly foreign: boolean;
  /** The letters that landed in it: they are part of the box's words, behind its own. */
  readonly html: string;
  readonly words: readonly Range[];
  /** The box it is while there is no other of its id, and the same as on the page, as {@link Found} has them. */
  readonly element: TextElement;
  placed: PageElement | null;
  joined: PageElement | null;
}

interface Mark {
  readonly t: "open" | "close" | "main" | "end" | "title";
  readonly from: number;
  readonly to: number;
  /** Id of a band, the attributes of `<main>`, or the title. */
  readonly value: string;
}

export type LineToken = Found | Husk | Mark;
export type Range = readonly [from: number, to: number];

export interface Line {
  /** With its line break, when it has one. */
  readonly text: string;
  readonly tokens: readonly LineToken[];
  /** Something stands here that is not shown and may be somebody's work: words, or a piece of an element. */
  readonly unread: boolean;
  /** Attributes without their tag: what is left when one person changes a text box and another removes it. */
  readonly remnants: readonly Range[];
}

/** What an element's line says beyond the model: a foreign ink name, `data-text` and the like (KB/AD-12). */
interface Unmodelled {
  readonly ink: string | null;
  readonly data: string;
}
const unmodelled = new WeakMap<PageElement, Unmodelled>();

/** Lets a changed copy of an element keep what the model does not know about it. */
export function keepUnmodelled(from: PageElement, to: PageElement): void {
  const kept = unmodelled.get(from);
  if (kept === undefined) return;
  const sameInk = from.type !== "image" && to.type !== "image" && from.ink === to.ink;
  const sameShape =
    from.type !== "stroke" || to.type !== "stroke" || sameNumbers(from.points, to.points);
  const next = { ink: sameInk ? kept.ink : null, data: sameShape ? kept.data : "" };
  if (next.ink !== null || next.data !== "") unmodelled.set(to, next);
}

/** The same element with another revision. */
export function withRev<T extends PageElement>(element: T, rev: number): T {
  const next = { ...element, rev };
  keepUnmodelled(element, next);
  return next;
}

export function sameNumbers(a: readonly number[] | null, b: readonly number[] | null): boolean {
  if (a === b) return true;
  if (a === null || b === null || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) if (a[i] !== b[i]) return false;
  return true;
}

const MAX_REV = 999_999_999;
const ID = "[A-Za-z0-9_-]{1,64}";
const STROKE_LINE = new RegExp(
  `^<svg id="(${ID})" class="s([^"<>]*)"(?: data-r="(\\d{1,9})")? style="left:(-?\\d{1,4})px;top:(-?\\d{1,6})px"(?: data-p="([\\da-zA-Z]*)")?((?: data-[a-z]+="[^"<>]*")*)><path(?: stroke-width="(\\d{1,4})")? d="([mlh\\d\\s,-]*)"/></svg>\n?$`,
);
const OPEN_LINE = new RegExp(`^<section id="(${ID})">\n?$`);
/**
 * Where something begins. Lines of one kind begin alike, and that common beginning is what a merge tears off;
 * so an element is known by its id and what follows, a band by its id and `">`, with or without the beginning.
 */
const START = new RegExp(
  `<(?:svg|div|img|section)(?!(?: id="${ID}(?:\\.[a-z0-9]{1,16})?" class="[stuiv][ "]| id="${ID}">))(?=[^<>]*?\\bid\\s*=)(?:\\s+[a-zA-Z][\\w:-]*(?:\\s*=\\s*(?:"[^"]*"|'[^']*'|[^\\s"'<>]+))?)*\\s*/?>|(${ID}(?:\\.[a-z0-9]{1,16})?)" class="([stuiv])(?=[ "])|(^|id="|>)(${ID})">|<?\\/section\\s*>|<main\\b|<\\/main\\s*>|<title>`,
  "g",
);
const ATTRIBUTE = /\s*([a-z][a-z-]*)="([^"<>]*)"/y;
const TAGS = {
  s: '<svg id="',
  t: '<div id="',
  u: '<div id="',
  v: '<div id="',
  i: '<img id="',
} as const;

/** Start of a tag of which `at` is the first letter behind `beginning`, as much of it as is still there. */
function withBeginning(text: string, at: number, beginning: string): number {
  let length = Math.min(at, beginning.length);
  while (length > 0 && !text.startsWith(beginning.slice(beginning.length - length), at - length)) {
    length -= 1;
  }
  return at - length;
}

export function readLine(text: string): Line {
  if (text === "</section>\n") return { text, tokens: CLOSE, unread: false, remnants: [] };
  if (text.startsWith("<svg")) {
    const m = STROKE_LINE.exec(text);
    if (m !== null) {
      const token = foundStroke(
        m[2],
        m[1],
        m[3],
        m[4],
        m[5],
        m[6],
        m[7],
        m[8],
        m[9],
        0,
        lineEnd(text),
      );
      if (token !== null) return { text, tokens: [token], unread: false, remnants: [] };
    }
  }
  const band = OPEN_LINE.exec(text);
  if (band !== null) {
    return {
      text,
      tokens: [{ t: "open", from: 0, to: lineEnd(text), value: band[1] }],
      unread: false,
      remnants: [],
    };
  }
  return readMixedLine(text);
}
const CLOSE: readonly LineToken[] = [{ t: "close", from: 0, to: 10, value: "" }];

function lineEnd(text: string): number {
  return text.endsWith("\n") ? text.length - 1 : text.length;
}

/** A line while it is read from its first letter to its last. */
interface Reading {
  readonly text: string;
  /** Without its line break. */
  readonly end: number;
  /** Where each search last began, and what it found. */
  readonly searches: Map<RegExp, { readonly from: number; readonly found: RegExpExecArray | null }>;
  /** Letters that may still be looked through for elements that turn out to be none, see {@link tooFar}. */
  left: number;
  /** One was not looked for any more, which the page tells: it may have been somebody's work. */
  refused: boolean;
}

/** What `pattern` finds at or behind `from`. From anywhere between that and an earlier beginning it would find the same. */
function ahead(line: Reading, pattern: RegExp, from: number): RegExpExecArray | null {
  const last = line.searches.get(pattern);
  if (
    last !== undefined &&
    from >= last.from &&
    (last.found === null || from <= last.found.index)
  ) {
    return last.found;
  }
  pattern.lastIndex = from;
  const found = pattern.exec(line.text);
  line.searches.set(pattern, { from, found });
  return found;
}

/** As often a whole line may be looked through in vain. */
const MAX_IN_VAIN = 20;
/** So near an element is always looked for: a line no longer than this is read to its last letter. */
const NEAR = 2_000;

/**
 * Beginnings of elements without an end or a content, thousands of them on one line, would each be looked for in all that
 * follows. A merge comes nowhere near that; what a hostile line has beyond it is told as not shown.
 */
function tooFar(line: Reading, letters: number): boolean {
  const refused = line.left < 0 && letters > NEAR;
  line.refused ||= refused;
  return refused;
}

/** The slow way: finds every whole element and what is left of torn ones, wherever they stand. */
function readMixedLine(text: string): Line {
  if (/^\s*$/.test(text)) return { text, tokens: [], unread: false, remnants: [] };
  if (/^\s*<(?:style|!doctype|html|\/html|head|\/head|meta|\/?body)\b/i.test(text)) {
    return { text, tokens: [], unread: false, remnants: [] };
  }
  const line: Reading = {
    text,
    end: lineEnd(text),
    searches: new Map(),
    left: MAX_IN_VAIN * text.length,
    refused: false,
  };
  const tokens: LineToken[] = [];
  const remnants: Range[] = [];
  let read = 0;
  let unread = false;
  START.lastIndex = 0;
  for (let start = START.exec(text); start !== null; start = START.exec(text)) {
    const behind = START.lastIndex;
    const token = readToken(line, start);
    if (token !== null) {
      const from = Math.max(read, token.from);
      if (looseIn(text, read, from, remnants)) unread = true;
      tokens.push(token);
      read = token.to;
    }
    START.lastIndex = Math.max(read, behind);
  }
  if (looseIn(text, read, text.length, remnants)) unread = true;
  return { text, tokens, unread: unread || line.refused, remnants };
}

/** A tag or the beginning of one, or a comment. */
const TAG_PIECE = /<!--[\s\S]*?(?:-->|$)|<\/?([a-zA-Z][a-zA-Z0-9]*)[^<>]*>?/g;
/**
 * Only what keeper itself writes behind the id of a box, and in the form it writes it; or blanks with nothing of it behind
 * them, taken at once so that they are not looked through again from each one. See {@link remnantsOf}.
 */
const REMNANT =
  /\s*(class="[a-z0-9 -]*"|data-r="\d*"|id="[\w.-]*"|style="(?:(?:left|top|width|height):-?[\d.]*px;?)*")|\s+/g;

/** Every attribute that lost its tag, with the blanks before it. */
function remnantsOf(text: string): RegExpExecArray[] {
  return [...text.matchAll(REMNANT)].filter((m) => m[1] !== undefined);
}
const WORD_TAG = /^(?:b|i|u|s|mark|code|a|br|ul|ol|li)$/i;

/**
 * What stands between the elements of a line. Attributes that lost their tag are nobody's work. Letters are: somebody typed
 * them into a box that another person removed at that moment. A piece of a tag counts when there is something in it.
 */
function looseIn(text: string, from: number, to: number, remnants: Range[]): boolean {
  const rest = text.slice(from, to);
  if (rest.trim() === "") return false;
  let unread = false;
  let words = "";
  let at = 0;
  const between = (end: number) => {
    const piece = rest.slice(at, end);
    for (const m of remnantsOf(piece)) {
      remnants.push([from + at + m.index, from + at + m.index + m[0].length]);
    }
    // Blanks go as well: only letters are asked for.
    words += piece.replace(REMNANT, "");
  };
  for (const m of rest.matchAll(TAG_PIECE)) {
    between(m.index);
    at = m.index + m[0].length;
    const formats = m[1] !== undefined && WORD_TAG.test(m[1]);
    if (!formats && (/="[^"]{4}/.test(m[0]) || m[0].length > 40)) unread = true;
  }
  between(rest.length);
  // The signs of a torn tag are no words.
  return unread || /[^\s<>"=/]/.test(words);
}

/** What stands between the elements of a line that nobody can see, but for attributes without their tag: words as a rule. */
export function looseRanges({ text, tokens, unread, remnants }: Line): Range[] {
  if (!unread) return [];
  const known = [...tokens.map(({ from, to }) => [from, to] as const), ...remnants];
  const out: Range[] = [];
  let at = 0;
  for (const [from, to] of known.sort((a, b) => a[0] - b[0])) {
    if (from > at) out.push([at, from]);
    at = Math.max(at, to);
  }
  if (at < text.length) out.push([at, text.length]);
  return out;
}

/** What stays together when what stands around elements is compared: a tag, an attribute that lost its tag, a letter. */
export function looseTokens(text: string): string[] {
  return text.split(/(<[^<>]*>)/).flatMap((part, i) => {
    if (i % 2 === 1) return [part];
    const out: string[] = [];
    let at = 0;
    for (const m of remnantsOf(part)) {
      for (const token of htmlTokens(part.slice(at, m.index))) out.push(token);
      out.push(m[0]);
      at = m.index + m[0].length;
    }
    return [...out, ...htmlTokens(part.slice(at))];
  });
}

function readToken(line: Reading, start: RegExpExecArray): LineToken | null {
  const { text, end } = line;
  const [whole, id, kind, , band] = start;
  const from = start.index;
  if (/^<(?:svg|div|img|section)\s/.test(whole)) return readForeign(line, from, whole);
  if (id !== undefined) {
    // `width:400px" class=` in loose letters: that is the end of a style, not an id.
    if (/[:;.=]/.test(text[from - 1] ?? "")) return null;
    const begins = withBeginning(text, from, TAGS[kind as keyof typeof TAGS]);
    return readElement(line, begins, id, kind, from);
  }
  if (band !== undefined) {
    const at = from + whole.length - band.length - 2;
    const to = from + whole.length;
    return { t: "open", from: withBeginning(text, at, '<section id="'), to, value: band };
  }
  if (whole.includes("/section")) return { t: "close", from, to: from + whole.length, value: "" };
  if (whole === "<title>") {
    const close = text.indexOf("</title>", from);
    const value = decodeText(text.slice(from + whole.length, close < 0 ? end : close));
    return { t: "title", from, to: close < 0 ? end : close + 8, value };
  }
  if (whole.startsWith("</main")) return { t: "end", from, to: from + whole.length, value: "" };
  const close = text.indexOf(">", from);
  const to = close < 0 ? end : close + 1;
  return { t: "main", from, to, value: text.slice(from + whole.length, to) };
}

/**
 * A tag as somebody else wrote it (another program, a formatter, a person): any order of attributes, any quotes, and
 * attributes keeper does not know. keeper writes one order only, see `writeElement`.
 */
function readForeign(line: Reading, from: number, whole: string): Found | Husk | Mark | null {
  const name = /^<([a-z]+)/.exec(whole)?.[1] ?? "";
  const values = foreignAttributes(whole);
  const id = values.get("id") ?? "";
  if (!new RegExp(`^${ID}(?:\\.[a-z0-9]{1,16})?$`).test(id)) return null;
  const to = from + whole.length;
  if (name === "section") return { t: "open", from, to, value: id };
  const classes = (values.get("class") ?? "").split(/\s+/);
  const kinds = name === "svg" ? ["s"] : name === "img" ? ["i"] : ["u", "t", "v"];
  const kind = kinds.find((it) => classes.includes(it));
  if (kind === undefined) return null;
  // From here on as if keeper had written it: what counts first in the class.
  values.set("class", [kind, ...classes.filter((it) => it !== kind && it !== "")].join(" "));
  const tag = tagOf(values, [values], to, true);
  if (kind === "s") return readStroke(line, from, to, id, tag);
  if (kind === "i") return foundImage(tag, id, from);
  return foundText(line, tag, id, from, [from + 1 + name.length, to - 1], true);
}

function foreignAttributes(tag: string): Map<string, string> {
  const values = new Map<string, string>();
  const one = /\s([a-zA-Z][\w:-]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'<>]+)))?/g;
  for (const m of tag.replace(/\/?>$/, "").matchAll(one)) {
    const name = m[1].toLowerCase();
    const value = (m[2] ?? m[3] ?? m[4] ?? "").replace(/"/g, "&quot;").replace(/[<>]/g, "");
    if (!values.has(name)) values.set(name, value);
  }
  return values;
}

function readElement(
  line: Reading,
  from: number,
  id: string,
  kind: string,
  at: number,
): Found | Husk | null {
  const { text } = line;
  const tag = readTag(line, at + id.length + 1);
  if (kind === "i") return foundImage(tag, id, from);
  if (kind !== "s") {
    const behind = tag.whole ? text.lastIndexOf(">", tag.to) : tag.to;
    return foundText(line, tag, id, from, [at + id.length + 1, behind], false);
  }
  return readStroke(line, from, at, id, tag);
}

/** A stroke: up to its own end, or, when that is lost, up to the next element. */
function readStroke(line: Reading, from: number, at: number, id: string, tag: Tag): Found | null {
  const { text } = line;
  const next = nextStart(line, tag.to);
  const close = ahead(line, STROKE_END, tag.to);
  const closes = close === null ? next + 1 : close.index + close[0].length;
  const to = closes <= next ? closes : next;
  if (tooFar(line, to - tag.to)) return null;
  const inside = text.slice(tag.whole ? tag.to : at, to);
  const foreign = /<path\s[^<>]*>/.exec(inside);
  const values = foreign === null ? new Map<string, string>() : foreignAttributes(foreign[0]);
  const path = values.get("d") ?? /\bd="(m[^"<>]*)/.exec(inside)?.[1];
  // Only relative lines are a stroke of keeper's; anything else would be drawn wrong, so it is left as it is.
  if (path === undefined || /[^mlh\d\s,-]/.test(path)) {
    line.left -= inside.length;
    return null;
  }
  const style = tag.get("style");
  const width =
    values.get("stroke-width") ??
    /\bstroke-width\s*:\s*(\d{1,4})/.exec(values.get("style") ?? "")?.[1] ??
    /\bstroke-width="(\d{1,4})/.exec(inside)?.[1];
  const stroke = foundStroke(
    tag.get("class").slice(1),
    id,
    tag.get("data-r"),
    measure(style, "left"),
    measure(style, "top"),
    tag.has("data-p") ? tag.get("data-p") : undefined,
    tag.data(),
    width !== undefined && /^\d{1,4}/.test(width) ? /^\d{1,4}/.exec(width)?.[0] : undefined,
    path,
    from,
    to,
  );
  if (stroke === null) line.left -= inside.length;
  return stroke;
}

const STROKE_END = /<\/svg\s*>/g;
const BOX_END = /<\/div>/g;
const NEXT = new RegExp(
  `${ID}(?:\\.[a-z0-9]{1,16})?" class="[stuiv][ "]|<?\\/section|<section\\b|<\\/main`,
  "g",
);

/** Where the next element or band begins at or behind `from`, or the end of the line. */
function nextStart(line: Reading, from: number): number {
  const { text, end } = line;
  const found = ahead(line, NEXT, from);
  if (found === null || found.index >= end) return end;
  return /^[</]/.test(found[0])
    ? found.index
    : Math.max(
        from,
        Math.min(...[TAGS.s, TAGS.t, TAGS.i].map((tag) => withBeginning(text, found.index, tag))),
      );
}

interface Tag {
  readonly to: number;
  readonly whole: boolean;
  has(name: string): boolean;
  get(name: string): string;
  /** What the model does not know and gives back unchanged. */
  data(): string;
  /** Every set of attributes, a new one with each `class`. */
  sets(): ReadonlyMap<string, string>[];
}

/** More than a merge of many people leaves behind one id; a hostile file has no more to say. */
const MAX_ATTRIBUTES = 200;

/** Attributes of a tag. Of two with one name the first counts, as in a browser. */
function readTag(line: Reading, from: number): Tag {
  const { text } = line;
  const values = new Map<string, string>();
  const sets: Map<string, string>[] = [];
  const add = (name: string, value: string) => {
    if (!values.has(name)) values.set(name, value);
    if (name === "class" || sets.length === 0) sets.push(new Map());
    sets[sets.length - 1].set(name, value);
  };
  let to = from;
  ATTRIBUTE.lastIndex = to;
  let count = 0;
  for (let m = ATTRIBUTE.exec(text); m !== null; m = ATTRIBUTE.exec(text)) {
    add(m[1], m[2]);
    to = ATTRIBUTE.lastIndex;
    count += 1;
    if (count === MAX_ATTRIBUTES) break;
  }
  const close = /^\s*\/?>/.exec(text.slice(to, to + 8));
  const whole = close !== null;
  if (close !== null) {
    to += close[0].length;
  } else {
    // Torn: take every attribute that can still be told apart before the tag's end or the next element. No search in
    // here goes further than that, or a hostile line would be read again from each of its beginnings.
    const next = nextStart(line, to);
    const stop = text.slice(to, next).search(/[<>]/);
    const last = stop < 0 ? next : to + stop;
    // A name without a value is taken as a whole too, or it would be tried again from each of its letters.
    for (const m of text.slice(to, last).matchAll(/([a-z][a-z-]*)(?:="([^"<>]*)"?)?/g)) {
      if (m[2] !== undefined) add(m[1], m[2]);
    }
    to = stop >= 0 && text[last] === ">" ? last + 1 : last;
  }
  return tagOf(values, sets, to, whole);
}

function tagOf(
  values: ReadonlyMap<string, string>,
  sets: ReadonlyMap<string, string>[],
  to: number,
  whole: boolean,
): Tag {
  return {
    to,
    whole,
    has: (name) => values.has(name),
    get: (name) => values.get(name) ?? "",
    sets: () => sets,
    data: () =>
      [...values]
        .filter(([name]) => /^(?:data-[a-z-]+|aria-[a-z]+|title|lang|dir|role)$/.test(name))
        .filter(([name]) => name !== "data-r" && name !== "data-p")
        .map(([name, value]) => ` ${name}="${value}"`)
        .join(""),
  };
}

function measure(style: string, name: string): string {
  return new RegExp(`(?:^|;)\\s*${name}\\s*:\\s*(-?\\d+(?:\\.\\d+)?)`).exec(style)?.[1] ?? "0";
}

/**
 * A measure in units. A merge can run two numbers into one (`130` and `155` become `13055`), which would put an
 * element where nobody finds it; so more digits than a page has are cut.
 */
function units(text: string, digits: number): number {
  const m = /^(-?)(\d+)(\.\d+)?$/.exec(text);
  if (m === null) return 0;
  const whole = m[2].length > digits ? m[2].slice(0, digits - 1) : `${m[2]}${m[3] ?? ""}`;
  const value = Math.round(Number(whole) * 10) / 10;
  return m[1] === "" || value === 0 ? value : -value;
}

function revision(text: string | undefined): number {
  if (text === undefined || text === "") return 1;
  return Math.min(MAX_REV, Number(text.slice(0, 9))) || 1;
}

function inkOf(
  names: readonly string[],
  known: ReadonlySet<string>,
): { ink: InkName; foreign: string | null } {
  const ink = names.find(isInk);
  if (ink !== undefined) return { ink, foreign: null };
  const foreign = names.find((name) => /^[a-z][a-z0-9-]*$/.test(name) && !known.has(name));
  return { ink: "ink", foreign: foreign ?? null };
}

const STROKE_WORDS: ReadonlySet<string> = new Set([
  "s",
  "pen",
  "marker",
  "shape",
  ...WIDTH_CLASSES.map((width) => `w${width}`),
]);
const TEXT_WORDS: ReadonlySet<string> = new Set(["t", "u", "v", "small", "body", "large"]);

function found(
  element: PageElement,
  extra: Unmodelled,
  from: number,
  to: number,
  box: Pick<Found, "attributes" | "foreign" | "words" | "closed" | "copy"> & {
    readonly lineId?: string;
  } = {
    attributes: [0, 0],
    foreign: false,
    words: [],
    closed: true,
    copy: false,
  },
): Found {
  if (extra.ink !== null || extra.data !== "") unmodelled.set(element, extra);
  return {
    t: "element",
    from,
    to,
    id: element.id,
    rev: element.rev,
    element,
    lineId: element.id,
    ...box,
    placed: null,
    joined: null,
  };
}

function foundStroke(
  classes: string,
  id: string,
  rev: string | undefined,
  left: string,
  top: string,
  pressure: string | undefined,
  data: string,
  width: string | undefined,
  path: string,
  from: number,
  to: number,
): Found | null {
  const points = decodePath(path);
  if (points === null) return null;
  let kind: StrokeKind = "pen";
  let tenths = WIDTH_CLASSES[0];
  let ink: { ink: InkName; foreign: string | null } = { ink: "ink", foreign: null };
  if (classes !== "") {
    const names = classes.split(" ").filter((name) => name !== "");
    kind = names.includes("marker") ? "marker" : names.includes("shape") ? "shape" : "pen";
    tenths = WIDTH_CLASSES.find((w) => names.includes(`w${w}`)) ?? tenths;
    ink = inkOf(names, STROKE_WORDS);
  }
  if (width !== undefined) tenths = Math.max(1, Number(width));
  // The file keeps whole units outside and the rest in the first move; the model starts at 0, 0.
  const dx = points[0];
  const dy = points[1];
  if (dx !== 0 || dy !== 0) {
    for (let i = 0; i < points.length; i += 2) {
      points[i] -= dx;
      points[i + 1] -= dy;
    }
  }
  const element: StrokeElement = {
    type: "stroke",
    id,
    rev: revision(rev),
    band: "",
    x: (units(left, 4) * 10 + dx) / 10,
    y: (units(top, 6) * 10 + dy) / 10,
    kind,
    ink: ink.ink,
    width: tenths / 10,
    points,
    pressure: pressure === undefined ? null : decodePressure(pressure, points.length / 2),
  };
  return found(element, { ink: ink.foreign, data }, from, to);
}

function foundImage(tag: Tag, id: string, from: number): Found | null {
  const src = safeImageSrc(tag.get("src"));
  if (src === null) return null;
  const style = tag.get("style");
  const element: ImageElement = {
    type: "image",
    id,
    rev: revision(tag.get("data-r")),
    band: "",
    x: units(measure(style, "left"), 4),
    y: units(measure(style, "top"), 6),
    w: Math.max(1, units(measure(style, "width"), 4)),
    h: Math.max(1, units(measure(style, "height"), 5)),
    src,
    alt: decodeText(tag.get("alt")),
  };
  return found(element, { ink: null, data: tag.data() }, from, tag.to);
}

/** Where a box stands of which nothing says it: at the left margin, as wide as a new one. */
const NO_PLACE = "left:60px;top:0px;width:480px";

/** The box that attributes tell of, and a foreign ink name among them. */
function boxOf(
  look: ReadonlyMap<string, string>,
  id: string,
  html: string,
): { readonly element: TextElement; readonly ink: string | null } {
  const names = (look.get("class") ?? "").split(" ");
  const style = look.get("style") ?? NO_PLACE;
  const { ink, foreign } = inkOf(names, TEXT_WORDS);
  const element: TextElement = {
    type: "text",
    id,
    rev: revision(look.get("data-r")),
    band: "",
    x: units(measure(style, "left"), 4),
    y: units(measure(style, "top"), 6),
    w: Math.max(1, units(measure(style, "width"), 4)),
    ink,
    size: names.includes("small") ? "small" : names.includes("large") ? "large" : "body",
    html,
  };
  return { element, ink: foreign };
}

function foundText(
  line: Reading,
  tag: Tag,
  lineId: string,
  from: number,
  attributes: Range,
  foreign: boolean,
): Found | Husk | null {
  const { text } = line;
  const [id] = lineId.split(".");
  const next = nextStart(line, tag.to);
  const close = ahead(line, BOX_END, tag.to);
  const closed = close !== null && close.index + 6 <= next;
  const stop = closed ? close.index : next;
  if (tooFar(line, stop - tag.to)) return null;
  const to = closed ? stop + 6 : stop;
  const words: Range[] = stop > tag.to ? [[tag.to, stop]] : [];
  const html = sanitizeHtml(text.slice(tag.to, stop));
  if (!closed && html === "") {
    line.left -= stop - tag.to;
    return null;
  }
  // Two people who changed the look at once leave two sets of attributes behind one id. If one of them moved the box
  // away, it is gone from here; otherwise the higher revision counts, then the first, as in a browser.
  const looks = tag.sets();
  const kinds = looks.map((look) => look.get("class")?.[0]);
  const husk = kinds.indexOf("u");
  if (husk >= 0) {
    const { element, ink } = boxOf(looks[husk], id, html);
    const data = tag.data();
    if (ink !== null || data !== "") unmodelled.set(element, { ink, data });
    const rest = { attributes, foreign, html, words, element, placed: null, joined: null };
    return { t: "husk", from, to, id, lineId, ...rest };
  }
  const copy = !kinds.includes("t");
  let best: ReadonlyMap<string, string> | null = null;
  looks.forEach((look, i) => {
    if (!copy && kinds[i] !== "t") return;
    if (best === null || revision(look.get("data-r")) > revision(best.get("data-r"))) best = look;
  });
  if (best === null) return null;
  const { element, ink } = boxOf(best, id, html);
  return found(element, { ink, data: tag.data() }, from, to, {
    attributes,
    foreign,
    words,
    closed,
    lineId,
    copy,
  });
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

const tenth = (value: number) => {
  const rounded = Math.round(value * 10) / 10;
  return Number.isFinite(rounded) && rounded !== 0 ? rounded : 0;
};

function revText(rev: number): string {
  return rev > 1 ? ` data-r="${rev}"` : "";
}

/** The line of an element with its line break. The band is where the line is put, not in it. */
export function writeElement(element: PageElement): string {
  const extra = unmodelled.get(element);
  const data = extra?.data ?? "";
  if (element.type === "stroke") {
    const { points } = element;
    const x = Math.round(element.x * 10);
    const y = Math.round(element.y * 10);
    const left = Math.floor(x / 10);
    const top = Math.floor(y / 10);
    const dx = x - left * 10 - Math.round(points[0]);
    const dy = y - top * 10 - Math.round(points[1]);
    const placed = points.map((value, i) => Math.round(value) + (i % 2 === 0 ? dx : dy));
    const width = Math.min(9999, Math.max(1, Math.round(element.width * 10)));
    const classed = WIDTH_CLASSES.indexOf(width);
    const ink = extra?.ink ?? (element.ink === "ink" ? "" : element.ink);
    const names = [
      "s",
      element.kind === "pen" ? "" : element.kind,
      classed > 0 ? `w${width}` : "",
      ink,
    ];
    const force =
      element.pressure === null
        ? ""
        : ` data-p="${encodePressure(element.pressure.slice(0, points.length / 2))}"`;
    return `<svg id="${element.id}" class="${names.filter((name) => name !== "").join(" ")}"${revText(element.rev)} style="left:${left}px;top:${top}px"${force}${data}><path${classed < 0 ? ` stroke-width="${width}"` : ""} d="${encodePath(placed)}"/></svg>\n`;
  }
  if (element.type === "image") {
    const { x, y, w, h } = element;
    return `<img id="${element.id}" class="i"${revText(element.rev)} style="left:${tenth(x)}px;top:${tenth(y)}px;width:${tenth(w)}px;height:${tenth(h)}px"${data} src="${element.src}" alt="${escapeAttribute(element.alt)}">\n`;
  }
  return writeBox(element, element.id);
}

/** The line of a text box. Each line has an id nobody else has: a box that moved leaves its old line behind. */
export function writeBox(element: TextElement, lineId: string): string {
  return `<div id="${lineId}"${writeAttributes(element)}>${sanitizeHtml(element.html)}</div>\n`;
}

export function writeAttributes(element: TextElement): string {
  const extra = unmodelled.get(element);
  const ink = extra?.ink ?? (element.ink === "ink" ? "" : element.ink);
  const names = ["t", element.size === "body" ? "" : element.size, ink].filter(
    (name) => name !== "",
  );
  return ` class="${names.join(" ")}"${revText(element.rev)} style="left:${tenth(element.x)}px;top:${tenth(element.y)}px;width:${tenth(element.w)}px"${extra?.data ?? ""}`;
}

/** Attributes of a box that has moved to another band: letters typed in the old place still land in it ({@link Husk}). */
export const HUSK = ' class="u"';
/** Attributes of an older copy of a box: not shown, but its words count. */
export const COPY = ' class="v"';
export const writeBand = (id: string) => `<section id="${id}">\n</section>\n`;
export const CLOSING = "</section>\n";
export const writeTitle = (title: string) => `<title>${escapeText(title)}</title>\n`;

export function writeMain(template: string, width: number): string {
  return `<main class="page ${template}" data-template="${template}" style="width:${Math.round(width)}px">\n`;
}

const LETTERS = "abcdefghijklmnopqrstuvwxyz";
const LETTERS_AND_DIGITS = `${LETTERS}0123456789`;

/** 10 characters of `[a-z0-9]`, the first a letter. */
export function newElementId(): string {
  const random = crypto.getRandomValues(new Uint32Array(10));
  let id = LETTERS[random[0] % 26];
  for (let i = 1; i < 10; i += 1) id += LETTERS_AND_DIGITS[random[i] % 36];
  return id;
}

export interface NewPage {
  readonly title: string;
  readonly template?: PageTemplate;
  readonly width?: number;
  readonly bands?: number;
}

/** What nothing in a page may do, said once more to an ordinary browser (KB/AD-10). */
const POLICY = "default-src 'none';style-src 'unsafe-inline';img-src 'self' file: data:";

export function newPageText(page: NewPage, newId: () => string = newElementId): string {
  const template = page.template ?? "dots";
  const width = page.width ?? (template === "board" ? BOARD_WIDTH : PAGE_WIDTH);
  let bands = "";
  for (let i = 0; i < Math.max(1, page.bands ?? NEW_PAGE_BANDS); i += 1)
    bands += writeBand(newId());
  return `<!doctype html>
<html lang="en" data-keeper-page="1">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="${POLICY}">
<meta name="referrer" content="no-referrer">
${writeTitle(page.title)}<style>${PAGE_STYLE}</style>
</head>
<body>
${writeMain(template, width)}${bands}</main>
</body>
</html>
`;
}

export function isPageText(text: string): boolean {
  return saysPage(text) || /^<main class="page /m.test(text);
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

export function splitLines(text: string): string[] {
  const out: string[] = [];
  let from = 0;
  for (let at = text.indexOf("\n"); at >= 0; at = text.indexOf("\n", from)) {
    out.push(text.slice(from, at + 1));
    from = at + 1;
  }
  if (from < text.length) out.push(text.slice(from));
  return out;
}

export const NO_BAND = "band~0";

function readMeta(title: string | null, main: string | null): PageMeta {
  const values = foreignAttributes(main ?? "");
  const names = (values.get("class") ?? "").split(/\s+/);
  const width = Number.parseFloat(measure(values.get("style") ?? "", "width")) || PAGE_WIDTH;
  return {
    title: title ?? "",
    template: names.find(isTemplate) ?? "blank",
    width: Math.min(9999, Math.max(200, width)),
  };
}

function inDrawingOrder(all: readonly PageElement[]): Map<string, PageElement> {
  const layers: PageElement[][] = [[], [], [], []];
  for (const it of all) {
    const layer = it.type === "image" ? 1 : it.type === "text" ? 2 : it.kind === "marker" ? 0 : 3;
    layers[layer].push(it);
  }
  const out = new Map<string, PageElement>();
  for (const layer of layers) for (const element of layer) out.set(element.id, element);
  return out;
}

/** A husk with letters in it, and the band it lies in. */
interface Fallen {
  readonly token: Husk;
  readonly home: string;
}

/**
 * Husks whose box is gone: each is one now, the first of several lines of one id, and holds the letters of all of them. Blanks and
 * tags without a word are nothing to see.
 */
function loneHusks(
  husks: ReadonlyMap<string, readonly Fallen[]>,
  boxes: ReadonlyMap<string, unknown>,
  top: string,
  width: number,
): PageElement[] {
  return [...husks].flatMap(([id, all]) => {
    if (boxes.has(id) || !all.some(({ token }) => plainWords(token.html) !== "")) return [];
    const [first, ...others] = all;
    // What stands above the first band is counted there, as elements are.
    const home = first.home === NO_BAND ? top : first.home;
    const typed = others.map(({ token }) => token.html);
    const html = typed.length > 0 ? joinWords(first.token.html, [], typed) : null;
    return [place(first.token, home, html, width)];
  });
}

/** Of several lines with one id one counts: the higher revision, then the later. A box keeps the words of all. */
function settleCopies(
  tokens: readonly Found[],
  homes: readonly string[],
  husks: ReadonlyMap<string, readonly Fallen[]>,
  top: string,
  width: number,
): PageElement[] {
  const all = new Map<string, number[]>();
  tokens.forEach(({ id }, i) => {
    const known = all.get(id);
    if (known === undefined) all.set(id, [i]);
    else known.push(i);
  });
  const ahead = (a: Found, b: Found) => (a.copy === b.copy ? a.rev > b.rev : b.copy);
  const winners = [...all.values()].map((copies) => ({
    copies,
    at: copies.reduce((best, i) => (ahead(tokens[best], tokens[i]) ? best : i)),
  }));
  winners.sort((a, b) => a.at - b.at);
  const boxes = winners.map(({ copies, at }) => {
    const token = tokens[at];
    const typed = (husks.get(token.id) ?? []).map((husk) => husk.token.html);
    let html: string | null = null;
    if (token.element.type === "text" && (copies.length > 1 || typed.length > 0)) {
      const others = copies.flatMap((i) => {
        const { element } = tokens[i];
        return i !== at && element.type === "text" ? [element.html] : [];
      });
      html = joinWords(token.element.html, others, typed);
    }
    return place(token, homes[at], html, width);
  });
  return [...boxes, ...loneHusks(husks, all, top, width)];
}

/** Puts the lines together to a page. `previous` lends its objects wherever nothing changed. */
export function assemble(lines: readonly Line[], previous: PageDoc | null): PageDoc {
  let title: string | null = null;
  let main: string | null = null;
  const bands: Band[] = [];
  const bandIds = new Map<string, number>();
  const tokens: Found[] = [];
  const homes: string[] = [];
  let husks: Map<string, Fallen[]> | null = null;
  let band = NO_BAND;
  let early = false;
  let unread: Set<string> | null = null;
  for (const line of lines) {
    for (const token of line.tokens) {
      if (token.t === "element") {
        if (band === NO_BAND) early = true;
        tokens.push(token);
        homes.push(band);
      } else if (token.t === "open") {
        const base = token.value || "band";
        const times = (bandIds.get(base) ?? 0) + 1;
        bandIds.set(base, times);
        const id = times > 1 || token.value === "" ? `${base}~${times}` : base;
        const known: Band | undefined = previous?.bands[bands.length];
        bands.push(known?.id === id ? known : { id });
        band = id;
      } else if (token.t === "husk") {
        if (token.html !== "") {
          husks ??= new Map();
          const known = husks.get(token.id);
          if (known === undefined) husks.set(token.id, [{ token, home: band }]);
          else known.push({ token, home: band });
        }
      } else if (token.t === "title") {
        title ??= token.value;
      } else if (token.t === "main") {
        main = token.value;
      }
    }
    if (line.unread) {
      unread ??= new Set();
      unread.add(band);
    }
  }
  if (bands.length === 0) bands.push({ id: NO_BAND });
  // What stands above the first band is counted there, as elements are.
  if (unread?.delete(NO_BAND)) unread.add(bands[0].id);
  const meta = readMeta(title, main);
  for (let i = 0; early && i < homes.length && homes[i] === NO_BAND; i += 1) homes[i] = bands[0].id;
  // Nearly every page has each element once; only then is one map enough.
  let elements = inDrawingOrder(tokens.map((token, i) => place(token, homes[i], null, meta.width)));
  if (elements.size < tokens.length || husks !== null) {
    elements = inDrawingOrder(
      settleCopies(tokens, homes, husks ?? new Map(), bands[0].id, meta.width),
    );
  }
  const sameBands =
    previous !== null &&
    previous.bands.length === bands.length &&
    bands.every((it, i) => it === previous.bands[i]);
  const old = previous?.meta;
  const sameMeta =
    old !== undefined &&
    old.title === meta.title &&
    old.template === meta.template &&
    old.width === meta.width;
  return {
    meta: sameMeta && old !== undefined ? old : meta,
    bands: sameBands && previous !== null ? previous.bands : bands,
    elements,
    unread: sameIds(previous?.unread, unread),
  };
}

const NOTHING: ReadonlySet<string> = new Set();

function sameIds(
  before: ReadonlySet<string> | undefined,
  now: ReadonlySet<string> | null,
): ReadonlySet<string> {
  if (now === null) return NOTHING;
  const same = before?.size === now.size && [...now].every((id) => before.has(id));
  return same && before !== undefined ? before : now;
}

/**
 * Brings the lines of one box together: the one that counts, its older copies, and what was typed where it stood before.
 * All of their letters, each once. Showing a deleted word again is a nuisance; dropping a written one is a loss.
 */
export function boxLetters(
  own: readonly string[],
  copies: readonly (readonly string[])[],
  typed: readonly (readonly string[])[],
): {
  readonly letter: string;
  readonly own: number;
  readonly in: readonly (readonly [number, number])[];
}[] {
  let all = own.map((letter, i) => ({ letter, own: i, in: [] as [number, number][] }));
  copies.forEach((copy, c) => {
    const next: typeof all = [];
    let at = 0;
    let theirs = 0;
    const edits = diffTokens(
      all.map((it) => it.letter),
      copy,
    );
    const end = { from: all.length, to: all.length, insert: [] };
    for (const { from, to, insert } of [...edits, end]) {
      for (; at < from; at += 1, theirs += 1) {
        all[at].in.push([c, theirs]);
        next.push(all[at]);
      }
      for (; at < to; at += 1) next.push(all[at]);
      for (const letter of insert) {
        next.push({ letter, own: -1, in: [[c, theirs]] });
        theirs += 1;
      }
    }
    all = next;
  });
  typed.forEach((letters, t) => {
    letters.forEach((letter, i) => {
      all.push({ letter, own: -1, in: [[copies.length + t, i]] });
    });
  });
  return all;
}

/** The words of one box from several texts of it: all of their letters, each once. */
export function joinWords(
  own: string,
  copies: readonly string[],
  typed: readonly string[],
): string {
  const others = copies.filter((html) => html !== own);
  const all = boxLetters(htmlTokens(own), others.map(htmlTokens), typed.map(htmlTokens));
  return sanitizeHtml(all.map((it) => it.letter).join(""));
}

function place(token: Found | Husk, band: string, html: string | null, width: number): PageElement {
  const { element } = token;
  // Whatever a merge made of the number: the element stays where a person can find it.
  const x = Math.min(element.x, width - 10);
  const known = html === null ? token.placed : token.joined;
  if (known !== null && known.band === band && known.x === x) {
    if (known.type !== "text" || known.html === (html ?? (element as TextElement).html))
      return known;
  }
  const next: PageElement =
    element.type === "text"
      ? { ...element, band, x, html: html ?? element.html }
      : { ...element, band, x };
  const extra = unmodelled.get(element);
  if (extra !== undefined) unmodelled.set(next, extra);
  if (html === null) token.placed = next;
  else token.joined = next;
  return next;
}

export function readLines(text: string): Line[] {
  return splitLines(text).map(readLine);
}

/** Reads a page, whatever a merge did to it. Never fails; what it cannot read is not shown. */
export function parsePage(text: string): PageDoc {
  return assemble(readLines(text), null);
}

/**
 * Whether a husk with these attributes is left of a removal: that raises the revision and keeps the look. A box that moves
 * leaves `class="u"` alone, and stands on another line. Where both came together it has moved: a change beats a removal.
 */
function isRemoval(attributes: string): boolean {
  const sets = attributes.split(/\s(?=class\s*=)/).filter((it) => /^class\s*=/.test(it));
  const husks = sets.length > 1 ? sets.filter((it) => /^class="u[" ]/.test(it)) : [attributes];
  return husks.every((it) => /\bdata-r\s*=/.test(it));
}

/**
 * Whether `text` has anything of the element `id` but what a removed box leaves behind. Such a husk is no piece of a box
 * that a merge tore: somebody took that box away. A husk that a move left says nothing of where the box went since.
 */
export function hasTraces(text: string, id: string): boolean {
  for (let at = text.indexOf(id); at !== -1; at = text.indexOf(id, at + 1)) {
    const from = text.lastIndexOf("\n", at) + 1;
    const end = text.indexOf("\n", at);
    const line = readLine(text.slice(from, end === -1 ? text.length : end));
    const husk = line.tokens.find((token) => token.from <= at - from && at - from < token.to);
    if (husk?.t !== "husk" || husk.id !== id || plainWords(husk.html) !== "") return true;
    if (!isRemoval(line.text.slice(...husk.attributes))) return true;
    at = from + husk.to - 1;
  }
  return false;
}

/** Lines of the page's body that hold something keeper cannot show ("Some parts of this page can't be shown"). */
export function unreadLines(text: string): number {
  return readLines(text).filter((line) => line.unread).length;
}

/** The page as plain text for a later search: the title, then the words from top to bottom. */
export function pageWords(doc: PageDoc): string {
  const level = new Map(doc.bands.map((band, i) => [band.id, i * BAND_HEIGHT]));
  const boxes: { readonly y: number; readonly x: number; readonly words: string }[] = [];
  for (const element of doc.elements.values()) {
    if (element.type === "stroke") continue;
    const words = element.type === "text" ? plainWords(element.html) : element.alt.trim();
    if (words !== "")
      boxes.push({ y: (level.get(element.band) ?? 0) + element.y, x: element.x, words });
  }
  boxes.sort((a, b) => a.y - b.y || a.x - b.x);
  return [doc.meta.title.trim(), ...boxes.map((box) => box.words)]
    .filter((it) => it !== "")
    .join("\n");
}
