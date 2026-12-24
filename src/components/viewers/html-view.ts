/**
 * HTML as a page rather than as angle brackets, and its text as something you
 * can change (Story 55.5, AD-88).
 *
 * # Nothing here is rendered from a string
 *
 * This repo's rule is `textContent`, never `innerHTML`, and six modules say so
 * in a comment. Rendering a `.html` file could look like the one place to break
 * it. It is not, and the rule is kept exactly:
 *
 * - `DOMParser.parseFromString` produces an **inert** document — scripts do not
 *   run, images are not fetched, `<link>` pulls nothing. Parsing is not
 *   rendering, and the parser is the browser's own rather than one written here.
 * - The view is then built **node by node** with `createElement` and
 *   `textContent`, through {@link KEPT_ELEMENTS} and {@link KEPT_ATTRIBUTES}.
 *   An allowlist, so an element nobody has thought about yet is dropped rather
 *   than carried through.
 *
 * The result is that no markup string ever reaches a live parser attached to
 * the document, which is the property that rule exists to protect.
 *
 * # Nothing is fetched
 *
 * NFR-11: keeper never fetches a remote URL, and a document a person opens must
 * not be able to report that they opened it. So a remote `src` is not loaded —
 * the address is shown as text instead, which is the same answer
 * `live-preview.ts` already gives a remote image in a note, for the same reason
 * stated there: hiding the destination made a remote embed look like a word
 * somebody typed.
 *
 * # Editing text, and why an edit can be refused
 *
 * The rendered half edits the **text**, and it does it by splicing the source
 * bytes the text came from — not by reserialising the document. A file opened,
 * edited in one paragraph and saved has to differ by that paragraph and nothing
 * else; a round trip through a serialiser rewrites quoting, self-closing tags
 * and whitespace, and this file is one somebody syncs between machines.
 *
 * The mapping from a rendered node to its source range is by **order**: the
 * parser's Nth text node is the scanner's Nth text run. That is true for every
 * document this can be handed, and "true as far as anyone knows" is not a thing
 * to write bytes on. So {@link spliceText} checks that the bytes at the range
 * are still the bytes the node was built from, and refuses when they are not.
 * A mapping bug costs an edit; it must never cost a file.
 */

/** A run of text in the source, and where it came from. */
export interface TextRun {
  /** The raw source text, entities and all. */
  readonly raw: string;
  /** Byte offsets into the source, `[from, to)`. */
  readonly from: number;
  readonly to: number;
}

/**
 * Elements that survive, mapped to what they are drawn as.
 *
 * Everything absent is dropped and its children are kept — so an unknown
 * element loses its box and never its text, and a `<script>` loses both (see
 * {@link DROPPED_WHOLE}).
 */
const KEPT_ELEMENTS: Record<string, string> = {
  a: "a",
  abbr: "abbr",
  address: "address",
  article: "article",
  aside: "aside",
  b: "b",
  blockquote: "blockquote",
  br: "br",
  code: "code",
  dd: "dd",
  del: "del",
  div: "div",
  dl: "dl",
  dt: "dt",
  em: "em",
  figcaption: "figcaption",
  figure: "figure",
  h1: "h1",
  h2: "h2",
  h3: "h3",
  h4: "h4",
  h5: "h5",
  h6: "h6",
  header: "header",
  hgroup: "hgroup",
  hr: "hr",
  i: "i",
  img: "img",
  li: "li",
  main: "main",
  mark: "mark",
  nav: "nav",
  ol: "ol",
  p: "p",
  pre: "pre",
  s: "s",
  section: "section",
  small: "small",
  span: "span",
  strong: "strong",
  sub: "sub",
  sup: "sup",
  caption: "caption",
  col: "col",
  colgroup: "colgroup",
  footer: "footer",
  table: "table",
  tbody: "tbody",
  td: "td",
  tfoot: "tfoot",
  th: "th",
  thead: "thead",
  tr: "tr",
  u: "u",
  ul: "ul",
};

/**
 * Elements whose CONTENT goes too, rather than being unwrapped.
 *
 * The distinction matters: an unknown `<custom-thing>` holds text a reader
 * wants, while a `<script>` holds a program and a `<style>` holds rules that
 * would be styling this application's own DOM if they were kept.
 */
const DROPPED_WHOLE = new Set(["script", "style", "template", "iframe", "object", "embed"]);

/**
 * The SVG elements this view will draw, and the reason SVG gets its own list.
 *
 * A deck's artwork is usually inline SVG — the file that prompted this had
 * twenty-two of them — and dropping the lot turned a designed page into a page
 * with the design taken out. But SVG is not decoration with a different
 * spelling: it can carry `<script>`, it can pull a document into itself with
 * `<use href>` or `<image href>`, and `<foreignObject>` puts arbitrary HTML back
 * inside a subtree that has already been filtered.
 *
 * So the shapes are kept and nothing that can fetch or execute is. An element
 * nobody has thought about is dropped whole rather than unwrapped, which is the
 * opposite of the HTML rule above and deliberate: unwrapping an unknown HTML
 * element leaves the text somebody wrote, while unwrapping an unknown SVG
 * element leaves geometry with no meaning.
 */
const KEPT_SVG: ReadonlySet<string> = new Set([
  "svg",
  "g",
  "path",
  "circle",
  "ellipse",
  "line",
  "polyline",
  "polygon",
  "rect",
  "text",
  "tspan",
  "title",
  "desc",
  "defs",
  "linearGradient",
  "radialGradient",
  "stop",
  "clipPath",
  "mask",
]);

/**
 * SVG attributes kept: geometry, painting and the two that name a shape for a
 * reader. Nothing that takes a URL, so `href`, `xlink:href`, `filter` and
 * `mask`'s external forms cannot reach out of the document.
 *
 * `style` goes through the same request filter the HTML side uses, because an
 * SVG `style` attribute can hold `url(...)` exactly like any other.
 */
const KEPT_SVG_ATTRS: ReadonlySet<string> = new Set([
  "viewBox",
  "width",
  "height",
  "x",
  "y",
  "x1",
  "y1",
  "x2",
  "y2",
  "cx",
  "cy",
  "r",
  "rx",
  "ry",
  "d",
  "points",
  "transform",
  "fill",
  "fill-opacity",
  "fill-rule",
  "stroke",
  "stroke-width",
  "stroke-linecap",
  "stroke-linejoin",
  "stroke-dasharray",
  "stroke-opacity",
  "opacity",
  "offset",
  "stop-color",
  "stop-opacity",
  "gradientUnits",
  "gradientTransform",
  "clipPathUnits",
  "maskUnits",
  "preserveAspectRatio",
  "class",
  "id",
  "text-anchor",
  "font-size",
  "font-family",
  "font-weight",
  "aria-label",
  "role",
]);

/** Build one SVG subtree, node by node, keeping only what is in the lists. */
function buildSvg(from: Element): SVGElement | null {
  const tag = from.tagName;
  if (!KEPT_SVG.has(tag)) {
    return null;
  }
  const element = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const attribute of Array.from(from.attributes)) {
    const name = attribute.name;
    if (name === "style") {
      element.setAttribute("style", safeCss(attribute.value));
      continue;
    }
    if (KEPT_SVG_ATTRS.has(name)) {
      const value = safeSvgValue(attribute.value);
      if (value !== null) {
        element.setAttribute(name, value);
      }
    }
  }
  for (const child of Array.from(from.childNodes)) {
    if (child.nodeType === Node.TEXT_NODE) {
      // Text inside `<text>`/`<tspan>`/`<title>` is part of the picture. It is
      // NOT a run the editor offers to retype: the source scanner does not know
      // about it, and a span here would put the run order out by one for the
      // whole rest of the document.
      element.appendChild(document.createTextNode(child.textContent ?? ""));
      continue;
    }
    if (child instanceof Element) {
      const built = buildSvg(child);
      if (built !== null) {
        element.appendChild(built);
      }
    }
  }
  return element;
}

/** Attributes kept, per element. Nothing global: `href` on a `<span>` means
 *  nothing, and a list per element is a list somebody has thought about. */
const KEPT_ATTRIBUTES: Record<string, readonly string[]> = {
  a: ["href", "title"],
  abbr: ["title"],
  img: ["alt", "title"],
  td: ["colspan", "rowspan"],
  th: ["colspan", "rowspan", "scope"],
};

/**
 * A stylesheet with every request taken out of it.
 *
 * The document's own CSS is what makes it look like itself, and dropping it was
 * why a deck rendered as a column of grey prose. Keeping it costs one thing:
 * CSS can fetch. `url(...)` in a `background`, a `src` in an `@font-face`, an
 * `@import` — each is a request the moment the rule applies, and NFR-11 says a
 * document a person opens must not be able to report that they opened it.
 *
 * So: every `@import` goes, and every `url(...)` that is not already a `data:`
 * URI is replaced by an empty one. A `data:` URI is bytes that were in the file
 * already and asks nothing of the network, which is exactly the test.
 *
 * A regular expression over CSS is not a parser and this does not pretend to be
 * one. It is deliberately over-eager: the failure it can produce is a rule that
 * does not apply, and the failure it must not produce is a request. Everything
 * matching `url(` up to its `)` is rewritten whatever it looked like.
 */
export function safeCss(text: string): string {
  return (
    plainCss(text)
      // `@import "x";` and `@import url(x);` alike — the whole statement, to the
      // semicolon, the block that follows it, or the end of the sheet.
      .replace(/@import[^;{]*(;|(?=\{)|$)/gi, "")
      // Any `@import` that survived that (it cannot import anything renamed).
      .replace(/@import/gi, "@blocked-import")
      // Anything that would be fetched. `data:` survives; nothing else does.
      .replace(/url\(\s*(['"]?)([^)]*?)\1\s*\)/gi, (whole, _quote, target: string) =>
        /^data:/i.test(target.trim()) ? whole : 'url("data:,")',
      )
      // A `url(` the pattern above did not close (one left open at the end of
      // the sheet is still fetched) is renamed, so its declaration is invalid.
      .replace(/url\((?!\s*['"]?data:)/gi, "blocked-url(")
      // The functions that fetch a bare string, not only a `url()`:
      // `image-set("x.png" 1x)`, `image("x.png")`, `cross-fade`, `src()`.
      .replace(
        /(^|[^\w-])((?:-webkit-)?image-set|image|cross-fade|element|src)(\s*\()/gi,
        (_whole, before: string, name: string, open: string) => `${before}blocked-${name}${open}`,
      )
  );
}

/**
 * `text` as the CSS tokenizer reads it, so the filters above see what the
 * browser will: comments removed (`u/**\/rl(` is not a call, but removing it
 * makes one, which the filters then catch), escapes decoded (`u\72 l(` is
 * `url(`, `@\69 mport` is `@import`), and every backslash left over dropped
 * so nothing can be escaped back in after the filters ran.
 */
function plainCss(text: string): string {
  return text
    .replace(/\/\*[\s\S]*?(\*\/|$)/g, "")
    .replace(/\\(\r\n|[\n\r\f])/g, "")
    .replace(/\\([0-9a-fA-F]{1,6})(\r\n|[ \t\n\r\f])?/g, (_whole, hex: string) => {
      const point = Number.parseInt(hex, 16);
      const valid = point > 0 && point <= 0x10ffff && (point < 0xd800 || point > 0xdfff);
      return valid ? String.fromCodePoint(point) : "\uFFFD";
    })
    .replace(/\\([\s\S])/g, "$1")
    .replace(/\\/g, "");
}

/**
 * An SVG presentation attribute's value, or `null` when it would fetch: a
 * `url(...)` is kept only as a reference into this document (`url(#grad)`,
 * which is how a gradient fills a shape); any other `url(`, `image-set(`,
 * escape or comment is dropped with the attribute.
 */
function safeSvgValue(value: string): string | null {
  const plain = plainCss(value);
  // A value the CSS tokenizer would read differently (an escape, a comment) is dropped whole: what
  // is checked below is then exactly what the engine reads.
  if (plain !== value) {
    return null;
  }
  const calls = plain.match(/[\w-]+\s*\(/g) ?? [];
  for (const call of calls) {
    const name = call.replace(/\s*\($/, "").toLowerCase();
    if (name === "url") {
      continue;
    }
    if (/image|cross-fade|element|src/.test(name)) {
      return null;
    }
  }
  const urls = plain.match(/url\(([^)]*)\)?/gi) ?? [];
  for (const url of urls) {
    if (!/^url\(\s*(['"]?)#[\w.:-]+\1\s*\)$/i.test(url)) {
      return null;
    }
  }
  return value;
}

/** A URL this app is willing to put in front of a reader as a link, or `null`.
 *  Never a request: an anchor is not followed until somebody clicks it, and the
 *  app's own link handling decides what happens then (the journey's leaf viewer
 *  reads it again through this before it acts). */
// The schemes a link keeps: the web, mail and keeper's own links. Anything else — `javascript:`,
// `data:`, `vbscript:`, `file:`, a relative path that would navigate keeper's own window — loses
// its `href` and keeps its text.
export function safeHref(value: string): string | null {
  const href = urlParserForm(value);
  const scheme = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(href)?.[1]?.toLowerCase();
  if (scheme === "http" || scheme === "https") {
    // A web address is what the URL parser makes of it: an absolute `http(s)://` URL, no user name
    // or password (`https://bank.example@evil.example/`), its host in punycode and every control
    // or bidirectional mark percent-encoded — what a reader is shown is where it goes.
    if (!/^https?:\/\//i.test(href)) return null;
    let parsed: URL;
    try {
      parsed = new URL(href);
    } catch {
      return null;
    }
    if (parsed.username !== "" || parsed.password !== "") return null;
    return parsed.href;
  }
  if (scheme === "mailto" || scheme === "keeper") return withoutHiddenMarks(href);
  return null;
}

/** Whether `point` is a C0 or C1 control, DEL, or a bidirectional mark or override. */
function isHiddenMark(point: number): boolean {
  return (
    point <= 0x1f ||
    (point >= 0x7f && point <= 0x9f) ||
    point === 0x061c ||
    point === 0x200e ||
    point === 0x200f ||
    (point >= 0x202a && point <= 0x202e) ||
    (point >= 0x2066 && point <= 0x2069)
  );
}

/** `text` without hidden marks ({@link isHiddenMark}): a `mailto:` or `keeper:` link shown as it acts. */
function withoutHiddenMarks(text: string): string {
  let out = "";
  for (const char of text) {
    if (!isHiddenMark(char.codePointAt(0) ?? 0)) out += char;
  }
  return out;
}

/**
 * `value` as the URL parser reads it: every ASCII tab and newline removed
 * wherever it is (`java&#x0a;script:` is `javascript:`), and leading and
 * trailing C0 controls and spaces trimmed (`&#x01;javascript:` too). A
 * control left inside the scheme makes it no scheme at all, so it is refused.
 */
function urlParserForm(value: string): string {
  let out = "";
  for (const char of value) {
    if (char !== "\t" && char !== "\n" && char !== "\r") {
      out += char;
    }
  }
  const isC0OrSpace = (char: string | undefined) =>
    char !== undefined && (char.codePointAt(0) ?? 0x21) <= 0x20;
  let start = 0;
  let end = out.length;
  while (start < end && isC0OrSpace(out[start])) {
    start += 1;
  }
  while (end > start && isC0OrSpace(out[end - 1])) {
    end -= 1;
  }
  return out.slice(start, end);
}

/** Void elements that live in `<head>` and carry no closing tag. */
const HEAD_ONLY_VOID = new Set(["base", "basefont", "bgsound", "link", "meta"]);

/** Elements skipped with raw/RCDATA scanning to their closing tag. */
const RAW_TEXT_TAGS = new Set([
  "script",
  "style",
  "iframe",
  "noembed",
  "noframes",
  "xmp",
  "title",
  "noscript",
]);

/** Elements skipped whole that may nest inside themselves. */
const NESTABLE_DROPPED_TAGS = new Set(["template", "object", "svg"]);

/** Void elements in {@link DROPPED_WHOLE} that have no closing tag. */
const VOID_DROPPED_TAGS = new Set(["embed"]);

/** Find the closing `>` of a tag starting at `open`, skipping quoted attribute values. */
function findTagEnd(source: string, open: number): number {
  let quote: '"' | "'" | null = null;
  let afterEquals = false;
  for (let i = open + 1; i < source.length; i += 1) {
    const ch = source[i];
    if (quote !== null) {
      if (ch === quote) {
        quote = null;
      }
      continue;
    }
    if (ch === ">") {
      return i;
    }
    if (afterEquals) {
      if (ch === '"' || ch === "'") {
        quote = ch;
        afterEquals = false;
      } else if (ch !== " " && ch !== "\t" && ch !== "\n" && ch !== "\r" && ch !== "\f") {
        afterEquals = false;
      }
    } else if (ch === "=") {
      afterEquals = true;
    }
  }
  return -1;
}

/** First non-ASCII-whitespace index in `[from, to)`, or `-1` if all whitespace. */
function firstNonAsciiWhitespace(source: string, from: number, to: number): number {
  for (let i = from; i < to; i += 1) {
    const ch = source[i];
    if (ch !== " " && ch !== "\t" && ch !== "\n" && ch !== "\r" && ch !== "\f") {
      return i;
    }
  }
  return -1;
}

/** Advance past the body and closing tag of a skipped element starting after `tagEnd`. */
function skipElementContent(
  source: string,
  tagName: string,
  tagEnd: number,
  rawTag: string,
): number {
  if (VOID_DROPPED_TAGS.has(tagName)) {
    return tagEnd + 1;
  }
  if (RAW_TEXT_TAGS.has(tagName)) {
    const lower = source.toLowerCase();
    const needle = `</${tagName}`;
    let searchFrom = tagEnd + 1;
    while (searchFrom < source.length) {
      const closing = lower.indexOf(needle, searchFrom);
      if (closing === -1) {
        return source.length;
      }
      const afterName = source[closing + needle.length];
      if (
        afterName === ">" ||
        afterName === "/" ||
        afterName === " " ||
        afterName === "\t" ||
        afterName === "\n" ||
        afterName === "\r" ||
        afterName === "\f"
      ) {
        const closeEnd = source.indexOf(">", closing + needle.length);
        return closeEnd === -1 ? source.length : closeEnd + 1;
      }
      searchFrom = closing + needle.length;
    }
    return source.length;
  }
  if (NESTABLE_DROPPED_TAGS.has(tagName)) {
    // Only foreign-content `<svg .../>` is self-closing in HTML5; `<template/>`
    // and `<object/>` still open an element.
    if (tagName === "svg" && /\/>\s*$/.test(rawTag)) {
      return tagEnd + 1;
    }
    let depth = 1;
    let at = tagEnd + 1;
    while (at < source.length && depth > 0) {
      const next = source.indexOf("<", at);
      if (next === -1) {
        return source.length;
      }
      if (source.startsWith("<!--", next)) {
        const close = source.indexOf("-->", next + 4);
        at = close === -1 ? source.length : close + 3;
        continue;
      }
      const end = findTagEnd(source, next);
      if (end === -1) {
        return source.length;
      }
      const nestedTag = source.slice(next, end + 1);
      const match = /^<(\/)?\s*([a-zA-Z][^\s/>]*)/.exec(nestedTag);
      if (match !== null && match[2].toLowerCase() === tagName) {
        if (match[1] === "/") {
          depth -= 1;
        } else if (!(tagName === "svg" && /\/>\s*$/.test(nestedTag))) {
          depth += 1;
        }
      }
      at = end + 1;
    }
    return at;
  }
  return tagEnd + 1;
}

/** Index of the next tag opener (`<` followed by a letter, `/`, `!` or `?`), or `-1`. */
function nextTagStart(source: string, from: number): number {
  let search = from;
  while (search < source.length) {
    const open = source.indexOf("<", search);
    if (open === -1) {
      return -1;
    }
    const next = source[open + 1];
    if (
      next !== undefined &&
      ((next >= "a" && next <= "z") ||
        (next >= "A" && next <= "Z") ||
        next === "/" ||
        next === "!" ||
        next === "?")
    ) {
      return open;
    }
    search = open + 1;
  }
  return -1;
}

/**
 * Every run of text in `source`'s body, in document order, with its offsets.
 *
 * Deliberately a scanner and not a parser: what is needed is where the text
 * IS, and the browser has already been asked what the document MEANS. It skips
 * everything `DOMParser` keeps out of `parsed.body` — doctypes, `<head>` and
 * head-only elements before body content, comments, `<svg>`, and the content of
 * the elements in {@link DROPPED_WHOLE} — so the two agree about how many body
 * runs there are (C1-REQ-01).
 */
export function scanTextRuns(source: string): TextRun[] {
  const runs: TextRun[] = [];
  let at = 0;
  let inHead = false;
  let inBody = false;

  while (at < source.length) {
    const open = nextTagStart(source, at);
    const textEnd = open === -1 ? source.length : open;
    if (textEnd > at) {
      if (inBody) {
        pushRun(runs, source, at, textEnd);
      } else if (!inHead) {
        // Before `<body>`, HTML5 ignores leading ASCII whitespace and enters
        // body on the first non-whitespace character.
        const firstNonSpace = firstNonAsciiWhitespace(source, at, textEnd);
        if (firstNonSpace !== -1) {
          inBody = true;
          pushRun(runs, source, firstNonSpace, textEnd);
        }
      }
    }
    if (open === -1) {
      break;
    }

    if (source.startsWith("<!--", open)) {
      const close = source.indexOf("-->", open + 4);
      at = close === -1 ? source.length : close + 3;
      continue;
    }
    if (source.startsWith("<!", open) || source.startsWith("<?", open)) {
      const close = source.indexOf(">", open + 2);
      at = close === -1 ? source.length : close + 1;
      continue;
    }

    const tagEnd = findTagEnd(source, open);
    if (tagEnd === -1) {
      // An unterminated tag: everything after it is markup nobody can read as
      // text, so there is no run in it.
      break;
    }
    const rawTag = source.slice(open, tagEnd + 1);
    const match = /^<(\/)?\s*([a-zA-Z][^\s/>]*)/.exec(rawTag);
    if (match === null) {
      at = tagEnd + 1;
      continue;
    }
    const isClosing = match[1] === "/";
    const lowered = match[2].toLowerCase();

    if (lowered === "html") {
      at = tagEnd + 1;
      continue;
    }
    if (lowered === "head") {
      if (!inBody) {
        inHead = !isClosing;
      }
      at = tagEnd + 1;
      continue;
    }
    if (lowered === "body") {
      if (!isClosing) {
        inHead = false;
        inBody = true;
        at = tagEnd + 1;
        continue;
      }
      // Everything before `</body>` has already been scanned; stopping here
      // keeps trailing whitespace between `</body>` and `</html>` (which HTML5
      // folds into the body's trailing text node) from creating an extra run.
      break;
    }

    if (!inBody) {
      if (HEAD_ONLY_VOID.has(lowered)) {
        at = tagEnd + 1;
        continue;
      }
      if (
        lowered === "title" ||
        lowered === "style" ||
        lowered === "script" ||
        lowered === "template" ||
        lowered === "noscript" ||
        lowered === "noframes"
      ) {
        at = isClosing ? tagEnd + 1 : skipElementContent(source, lowered, tagEnd, rawTag);
        continue;
      }
      if (inHead) {
        if (isClosing) {
          at = tagEnd + 1;
          continue;
        }
        inHead = false;
        inBody = true;
      } else if (!isClosing) {
        inBody = true;
      } else {
        at = tagEnd + 1;
        continue;
      }
    }

    if (!isClosing && (DROPPED_WHOLE.has(lowered) || lowered === "svg")) {
      at = skipElementContent(source, lowered, tagEnd, rawTag);
      continue;
    }
    at = tagEnd + 1;
  }
  return runs;
}

function pushRun(runs: TextRun[], source: string, from: number, to: number): void {
  if (to <= from) {
    return;
  }
  runs.push({ raw: source.slice(from, to), from, to });
}

export interface BuiltHtml {
  /** The fragment to mount. Built, never parsed from a string. */
  readonly node: DocumentFragment;
  /** One entry per editable text node, in the order they were created. Empty when not {@link aligned}. */
  readonly runs: TextRun[];
  /** Whether every text node was proven to stand where its run says. Where it is not, nothing is
   *  editable: an edit would land in another place of the file. */
  readonly aligned: boolean;
  /** The document's own stylesheets, with every request filtered out of them.
   *  Mounted by the caller into the same shadow root as {@link node}, which is
   *  what keeps them off the application around it. */
  readonly styles: readonly string[];
}

/** The text nodes {@link buildHtmlView} draws, in its order. */
function drawnTexts(from: Node, into: string[] = []): string[] {
  for (const child of Array.from(from.childNodes)) {
    if (child.nodeType === Node.TEXT_NODE) {
      into.push(child.textContent ?? "");
    } else if (child instanceof Element) {
      const tag = child.tagName.toLowerCase();
      if (tag !== "style" && tag !== "svg" && !DROPPED_WHOLE.has(tag)) {
        drawnTexts(child, into);
      }
    }
  }
  return into;
}

const BLANK = /^[ \t\n\r\f]*$/;

/** What the parser reads in each run: line ends as `\n`, character references resolved. */
function decodeRuns(runs: readonly TextRun[]): string[] {
  const texts = runs.map((run) => run.raw.replace(/\r\n?/g, "\n"));
  const coded = texts.flatMap((text, index) => (text.includes("&") ? [index] : []));
  if (coded.length === 0) {
    return texts;
  }
  // One parse for all of them. The parser drops one newline right after `<textarea>`, so each is
  // given one to drop; a run holds no tag, so nothing in it can end its element.
  const page = coded.map((index) => `<textarea>\n${texts[index]}</textarea>`).join("");
  const read = new DOMParser().parseFromString(page, "text/html").querySelectorAll("textarea");
  coded.forEach((index, at) => {
    texts[index] = read[at]?.textContent ?? "";
  });
  return texts;
}

/**
 * Whether the scanner's runs are the parser's text nodes, one for one and in order.
 *
 * The scanner knows where text is and not how a browser repairs markup: a stray end tag joins two
 * runs into one node, and text loose in a table moves in front of it. So the parser is asked: every
 * run is replaced by a mark of its own, the marked copy is parsed, and the marks must come back in
 * order, each alone in its node. Marks also tell two equal texts apart, which comparing texts cannot.
 */
function runsAligned(source: string, runs: readonly TextRun[], body: HTMLElement): boolean {
  let marked = "";
  let at = 0;
  const expected = runs.map((run, index) => {
    // Blank text stays as it is: a parser treats it differently from any other.
    const mark = BLANK.test(run.raw) ? run.raw : `\uE000${index}\uE001`;
    marked += source.slice(at, run.from) + mark;
    at = run.to;
    return mark;
  });
  marked += source.slice(at);
  const marks = drawnTexts(new DOMParser().parseFromString(marked, "text/html").body);
  const texts = drawnTexts(body);
  // Text after the last run (behind `</body>`) has no run and is not editable.
  if (marks.length !== texts.length || marks.length < runs.length) {
    return false;
  }
  const decoded = decodeRuns(runs);
  return runs.every((run, index) => {
    if (BLANK.test(run.raw)) {
      // Never offered for editing, and the last one also takes up the blanks behind `</body>`.
      return BLANK.test(marks[index]) && BLANK.test(texts[index]);
    }
    const read = decoded[index];
    // The parser drops one newline right after `<pre>`.
    return (
      marks[index] === expected[index] &&
      (texts[index] === read || (read.startsWith("\n") && texts[index] === read.slice(1)))
    );
  });
}

/**
 * Parse `source` and build a safe view of it.
 *
 * The returned `runs` are those of the text nodes carrying {@link TEXT_RUN_ATTR}. They are matched
 * by order, and {@link runsAligned} proves the match before any of them is offered.
 */
export function buildHtmlView(source: string): BuiltHtml {
  const parsed = new DOMParser().parseFromString(source, "text/html");
  const found = scanTextRuns(source);
  const aligned = runsAligned(source, found, parsed.body);
  const scanned = aligned ? found : [];
  const fragment = document.createDocumentFragment();
  const runs: TextRun[] = [];
  const styles: string[] = [];
  let nextRun = 0;

  const walk = (from: Node, into: Node): void => {
    for (const child of Array.from(from.childNodes)) {
      if (child.nodeType === Node.TEXT_NODE) {
        const run = scanned[nextRun];
        nextRun += 1;
        const span = document.createElement("span");
        span.className = HTML_TEXT_CLASS;
        // `textContent`, and the text the PARSER produced — entities resolved,
        // which is what the reader is looking at and therefore what they are
        // editing.
        span.textContent = child.textContent ?? "";
        if (run !== undefined) {
          span.setAttribute(TEXT_RUN_ATTR, String(runs.length));
          runs.push(run);
        }
        into.appendChild(span);
        continue;
      }
      if (!(child instanceof Element)) {
        continue;
      }
      const tag = child.tagName.toLowerCase();
      if (tag === "style") {
        // Kept, filtered, and carried out separately rather than appended here:
        // it belongs to the whole view, and a `<style>` sitting between two
        // paragraphs in the built tree would be a text node in the run order
        // that the source scanner knows nothing about.
        styles.push(safeCss(child.textContent ?? ""));
        continue;
      }
      if (DROPPED_WHOLE.has(tag)) {
        continue;
      }
      if (tag === "svg") {
        const drawn = buildSvg(child);
        if (drawn !== null) {
          into.appendChild(drawn);
        }
        continue;
      }
      const kept = KEPT_ELEMENTS[tag];
      if (kept === undefined) {
        // Unwrapped, not dropped: an element nobody has thought about still
        // holds text somebody wrote.
        walk(child, into);
        continue;
      }
      const element = document.createElement(kept);
      // `class` and `style` on every element, not per tag. They carry no
      // behaviour and they are most of what a document looks like — dropping
      // them is what turned a laid-out deck into a column of grey prose. They
      // are safe here for the reason the stylesheet is: this subtree lives in a
      // shadow root, so a rule in it cannot reach the application around it.
      // The inline one still goes through the request filter, because a `style`
      // attribute can fetch exactly like a rule can.
      const classes = child.getAttribute("class");
      if (classes !== null) {
        element.setAttribute("class", classes);
      }
      const inline = child.getAttribute("style");
      if (inline !== null) {
        element.setAttribute("style", safeCss(inline));
      }
      for (const name of KEPT_ATTRIBUTES[tag] ?? []) {
        const value = child.getAttribute(name);
        if (value === null) {
          continue;
        }
        if (name === "href") {
          const href = safeHref(value);
          if (href !== null) {
            element.setAttribute("href", href);
          }
          continue;
        }
        element.setAttribute(name, value);
      }
      if (tag === "img") {
        // A `data:` source is bytes that were already in this file. Showing it
        // asks the network for nothing, which is the whole of NFR-11's test —
        // the rule is that a document must not be able to report that somebody
        // opened it, and a picture that travels inside the document reports
        // nothing. A deck's artwork is usually exactly this, and dropping it
        // turned a designed page into a page with the design taken out.
        const src = child.getAttribute("src") ?? "";
        if (/^data:image\//i.test(src.trim())) {
          element.setAttribute("src", src.trim());
          const described = child.getAttribute("alt");
          element.setAttribute("alt", described ?? "");
          into.appendChild(element);
          continue;
        }
        // The address as text, never a request (NFR-11). An `<img>` with no
        // `src` is an empty box that tells the reader nothing, so what goes in
        // is what the file says the picture is.
        const shown = child.getAttribute("alt")?.trim();
        const address = child.getAttribute("src") ?? "";
        element.setAttribute("alt", shown === undefined || shown === "" ? address : shown);
        const caption = document.createElement("span");
        caption.className = HTML_ADDRESS_CLASS;
        caption.textContent = address === "" ? "image" : `image: ${address}`;
        into.appendChild(caption);
        continue;
      }
      into.appendChild(element);
      walk(child, element);
    }
  };

  // The head first, and only for its stylesheets: a document keeps its rules
  // there and the walk below has always started at the body.
  for (const sheet of Array.from(parsed.head.querySelectorAll("style"))) {
    styles.push(safeCss(sheet.textContent ?? ""));
  }
  walk(parsed.body, fragment);
  return { node: fragment, runs, aligned, styles };
}

/** Marks a span the reader may type into, and indexes it into `runs`. */
export const TEXT_RUN_ATTR = "data-html-run";
/** The class every editable text span carries. */
export const HTML_TEXT_CLASS = "keeper-html-text";
/** The class a not-fetched address is shown under. */
export const HTML_ADDRESS_CLASS = "keeper-html-address";

/** What a refused splice says, so the caller shows a sentence rather than
 *  inventing one. */
export const SPLICE_REFUSAL =
  "keeper could not apply that edit: the file changed underneath this view. " +
  "Switch to Source, which is always the file's own bytes.";

/** Escape plain text typed in the rendered page before splicing into HTML source (C1-REQ-03). */
export function escapeHtmlText(text: string): string {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

/** Said above a page whose text cannot be tied to its place in the file. */
export const NOT_EDITABLE_HERE =
  "This page can only be read here: its markup has mistakes that a browser repairs, so keeper " +
  "cannot tell where an edit belongs. Edit it in Source.";

export type SpliceResult = { ok: true; text: string } | { ok: false; reason: string };

export type SpliceRunResult =
  | { ok: true; text: string; runs: TextRun[] }
  | { ok: false; reason: string };

/**
 * Replace one run's bytes in `source`, escaping `<`, `>` and `&`, or refuse.
 *
 * The check is the whole point. The mapping from a rendered node to a source
 * range is by order, and order is a property of two things agreeing — so before
 * anything is written, the bytes at the range must still be the bytes the run
 * was built from. When they are not, the buffer moved under the view, and the
 * honest outcome is a sentence and an untouched file.
 */
export function spliceText(source: string, run: TextRun, replacement: string): SpliceResult {
  if (run.from < 0 || run.to > source.length || run.from > run.to) {
    return { ok: false, reason: SPLICE_REFUSAL };
  }
  if (source.slice(run.from, run.to) !== run.raw) {
    return { ok: false, reason: SPLICE_REFUSAL };
  }
  const encoded = escapeHtmlText(replacement);
  return { ok: true, text: source.slice(0, run.from) + encoded + source.slice(run.to) };
}

/**
 * Splice one run at `index` and advance every later run's offsets by the new
 * length delta, so subsequent edits in this run or any later run land at the
 * exact right bytes (C1-REQ-02, C1-REQ-03).
 */
export function spliceRun(
  source: string,
  runs: readonly TextRun[],
  index: number,
  replacement: string,
): SpliceRunResult {
  const run = runs[index];
  if (run === undefined) {
    return { ok: false, reason: SPLICE_REFUSAL };
  }
  const spliced = spliceText(source, run, replacement);
  if (!spliced.ok) {
    return spliced;
  }
  const encoded = escapeHtmlText(replacement);
  const delta = encoded.length - (run.to - run.from);
  const nextRuns = runs.map((entry, i) => {
    if (i < index) {
      return entry;
    }
    if (i === index) {
      return { raw: encoded, from: entry.from, to: entry.from + encoded.length };
    }
    return { raw: entry.raw, from: entry.from + delta, to: entry.to + delta };
  });
  return { ok: true, text: spliced.text, runs: nextRuns };
}
