/**
 * The words of a text box, made safe (KB/AD-10). Nothing is taken over from the input: the output is written
 * anew from a short list of tags and from escaped text, so it is safe whatever a browser would have made of the input.
 *
 * Kept: `b i u s mark code br ul ol li` and `a` with an http, https, mailto or keeper address. A list to tick off
 * is `<ul class="todo">` with `<li>` and `<li class="done">`; it needs no script.
 */

const INLINE = new Set(["b", "i", "u", "s", "mark", "code", "a"]);
const LISTS = new Set(["ul", "ol"]);
const SAME_AS: ReadonlyMap<string, string> = new Map([
  ["strong", "b"],
  ["em", "i"],
  ["del", "s"],
  ["strike", "s"],
  ["ins", "u"],
]);
/** Start a new line in a browser; here a line break stands for them. */
const BLOCKS = new Set(
  "p div section article header footer main aside nav blockquote pre table tr h1 h2 h3 h4 h5 h6 hr dl dt dd figure form fieldset address".split(
    " ",
  ),
);
/** What stands inside these is no text of the page. */
const SILENT = new Set(
  "script style template iframe object embed noscript noembed noframes textarea title xmp svg math head select video audio canvas".split(
    " ",
  ),
);
const SAFE_LINK = /^(?:https?:\/\/|mailto:|keeper:\/\/)/i;
const MAX_DEPTH = 24;

const TOKEN = /<!--|<\/?([a-zA-Z][a-zA-Z0-9]*)((?:"[^"]*"|'[^']*'|[^"'<>])*)>/g;
const ENTITY = /&(?:#(\d{1,7})|#[xX]([\da-fA-F]{1,6})|([a-zA-Z][a-zA-Z\d]{1,31}));/g;
const NAMED_ENTITY = /(&[a-zA-Z][a-zA-Z\d]{1,31};)/;
const NAMED: ReadonlyMap<string, string> = new Map([
  ["amp", "&"],
  ["lt", "<"],
  ["gt", ">"],
  ["quot", '"'],
  ["apos", "'"],
  ["nbsp", "\u00a0"],
]);

function character(code: number): string {
  const allowed = code >= 32 && !(code >= 127 && code < 160) && !(code >= 0xd800 && code < 0xe000);
  return allowed && code <= 0x10ffff ? String.fromCodePoint(code) : " ";
}

/** Text as it reads: `&amp;` becomes `&`. An entity this module does not know stays as written. */
export function decodeText(text: string): string {
  if (!text.includes("&")) return text;
  return text.replace(ENTITY, (whole, decimal, hex, name) => {
    if (decimal !== undefined) return character(Number(decimal));
    if (hex !== undefined) return character(Number.parseInt(hex, 16));
    return NAMED.get(name) ?? whole;
  });
}

/** Text for between tags. Line breaks and control characters become spaces: an element is one line. */
export function escapeText(text: string): string {
  return (
    text
      // biome-ignore lint/suspicious/noControlCharactersInRegex: they are what has to go
      .replace(/[\u0000-\u001f\u007f-\u009f\u2028\u2029]/g, " ")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
  );
}

export function escapeAttribute(text: string): string {
  return escapeText(text).replace(/"/g, "&quot;");
}

function attribute(attributes: string, name: string): string | null {
  const found = new RegExp(
    `(?:^|\\s)${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s"'>]+))`,
    "i",
  ).exec(attributes);
  return found === null ? null : decodeText(found[1] ?? found[2] ?? found[3] ?? "");
}

function safeLink(attributes: string): string | null {
  const href = attribute(attributes, "href");
  if (href === null) return null;
  // biome-ignore lint/suspicious/noControlCharactersInRegex: browsers skip them inside a scheme
  const address = href.replace(/[\u0000-\u0020\u007f-\u009f]/g, "");
  return SAFE_LINK.test(address) ? address : null;
}

/** Allowlisted HTML on one line. Applying it twice changes nothing. */
export function sanitizeHtml(html: string): string {
  if (!/[<>&]/.test(html)) return escapeText(html);
  let out = "";
  /** Open tags; `""` for one that was dropped and whose end has to be dropped as well. */
  const open: { readonly name: string; readonly written: string }[] = [];
  const isOpen = (name: string) => open.some((tag) => tag.written === name);
  const closeTo = (index: number) => {
    while (open.length > index) {
      const tag = open.pop();
      if (tag !== undefined && tag.written !== "") out += `</${tag.written}>`;
    }
  };
  let silent: string | null = null;
  let breakBefore = false;
  const text = (raw: string) => {
    if (raw === "" || silent !== null) return;
    if (breakBefore && out !== "" && raw.trim() !== "") {
      out += "<br>";
      breakBefore = false;
    }
    // An entity this module does not know stays as written; everything else is read and written anew.
    out += raw
      .split(NAMED_ENTITY)
      .map((part, i) =>
        i % 2 === 1 && !NAMED.has(part.slice(1, -1)) ? part : escapeText(decodeText(part)),
      )
      .join("");
  };
  let at = 0;
  let unended = false;
  TOKEN.lastIndex = 0;
  for (let token = TOKEN.exec(html); token !== null; token = TOKEN.exec(html)) {
    if (token[1] === undefined) {
      // A comment nobody ends is text. Known once, or each one would look for its end through the whole rest.
      const end: number = unended ? -1 : html.indexOf("-->", TOKEN.lastIndex);
      unended = end < 0;
      if (unended) continue;
      text(html.slice(at, token.index));
      at = end + 3;
      TOKEN.lastIndex = at;
      continue;
    }
    text(html.slice(at, token.index));
    at = TOKEN.lastIndex;
    const ending = token[0].startsWith("</");
    const lower = token[1].toLowerCase();
    const name = SAME_AS.get(lower) ?? lower;
    if (silent !== null) {
      if (ending && name === silent) silent = null;
      continue;
    }
    if (SILENT.has(name)) {
      if (!ending && !token[2].endsWith("/")) silent = name;
      continue;
    }
    if (name === "br") {
      out += "<br>";
      breakBefore = false;
      continue;
    }
    if (BLOCKS.has(name)) {
      breakBefore = true;
      continue;
    }
    if (!INLINE.has(name) && !LISTS.has(name) && name !== "li") continue;
    if (ending) {
      let index = open.length - 1;
      while (index >= 0 && open[index].name !== name) index -= 1;
      if (index >= 0) closeTo(index);
      continue;
    }
    if (breakBefore && out !== "" && INLINE.has(name)) out += "<br>";
    breakBefore = false;
    if (name === "li") {
      let list = open.length - 1;
      while (list >= 0 && !LISTS.has(open[list].written) && open[list].written !== "li") list -= 1;
      if (list < 0) continue;
      closeTo(open[list].written === "li" ? list : list + 1);
      const done = attribute(token[2], "class") === "done";
      out += done ? '<li class="done">' : "<li>";
      open.push({ name, written: name });
      continue;
    }
    let written = open.length >= MAX_DEPTH || (INLINE.has(name) && isOpen(name)) ? "" : name;
    let tag = `<${name}>`;
    if (name === "a") {
      const href = safeLink(token[2]);
      if (href === null) written = "";
      else tag = `<a href="${escapeAttribute(href)}">`;
    } else if (name === "ul" && attribute(token[2], "class") === "todo") {
      tag = '<ul class="todo">';
    }
    if (written !== "") out += tag;
    open.push({ name, written });
  }
  text(html.slice(at));
  closeTo(0);
  return out;
}

/** What stays together when words are changed letter by letter: a tag, an entity, one character. */
export function htmlTokens(html: string): string[] {
  return html.match(/<[^<>]*>|&#?[a-zA-Z\d]{1,32};|[\ud800-\udbff][\udc00-\udfff]|[\s\S]/g) ?? [];
}

/** The words of a box as plain text; breaks and list items on lines of their own. */
export function plainWords(html: string): string {
  return decodeText(html.replace(/<(?:br|\/?ul|\/?ol|li)\b[^<>]*>/g, "\n").replace(/<[^<>]*>/g, ""))
    .replace(/[ \t\u00a0]*\n\s*/g, "\n")
    .trim();
}

/** `assets/<name>` with a plain name, as keeper writes it; anything else is not shown (KB/AD-6). */
export function safeImageSrc(src: string): string | null {
  return /^assets\/[A-Za-z0-9_][A-Za-z0-9_.-]{0,199}$/.test(src) ? src : null;
}
