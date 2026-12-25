/**
 * The words of a text box between the page's text and an editable element.
 *
 * Bold and italic belong to a whole box, so they are held apart from its words while it is edited: a box may be bold
 * before its first letter. Two people in one box are merged by {@link mergeWords}, which keeps every letter
 * either of them typed.
 */
import { htmlTokens, sanitizeHtml } from "@/lib/keeperbook/sanitize";
import { carryOver, diffTokens } from "@/lib/keeperbook/words";

export interface BoxWords {
  readonly bold: boolean;
  readonly italic: boolean;
  readonly inner: string;
}

const wrapped = (html: string, tag: "b" | "i") =>
  html.startsWith(`<${tag}>`) && html.indexOf(`</${tag}>`) === html.length - `</${tag}>`.length;

export function splitWords(html: string): BoxWords {
  let inner = html;
  let bold = false;
  let italic = false;
  for (;;) {
    if (!bold && wrapped(inner, "b")) bold = true;
    else if (!italic && wrapped(inner, "i")) italic = true;
    else return { bold, italic, inner };
    inner = inner.slice(3, -4);
  }
}

/** A tag that already stands on a part is taken out of it first: the whole box has it now. */
export function joinWords({ bold, italic, inner }: BoxWords): string {
  if (inner === "") return "";
  let html = inner;
  if (italic) html = `<i>${html.replace(/<\/?i>/g, "")}</i>`;
  if (bold) html = `<b>${html.replace(/<\/?b>/g, "")}</b>`;
  return html;
}

/** Both sides' changes to `base`: what either added stays, what either took out goes. */
export function mergeTokens(base: string, mine: string, theirs: string): string {
  if (base === theirs || mine === theirs) return mine;
  if (base === mine) return theirs;
  const merged = carryOver(htmlTokens(base), htmlTokens(mine), htmlTokens(theirs));
  return sanitizeHtml(merged.join(""));
}

export function mergeWords(base: BoxWords, mine: BoxWords, theirs: BoxWords): BoxWords {
  return {
    bold: mine.bold === base.bold ? theirs.bold : mine.bold,
    italic: mine.italic === base.italic ? theirs.italic : mine.italic,
    inner: mergeTokens(base.inner, mine.inner, theirs.inner),
  };
}

export const sameWords = (a: BoxWords, b: BoxWords) =>
  a.bold === b.bold && a.italic === b.italic && a.inner === b.inner;

/** Where a caret at `offset` of `from` stands in `to`. Letters added right at it come after it. */
export function moveOffset(from: string, to: string, offset: number): number {
  let shift = 0;
  for (const edit of diffTokens(from.split(""), to.split(""))) {
    if (edit.from >= offset) break;
    if (edit.to > offset) return edit.from + shift + edit.insert.length;
    shift += edit.insert.length - (edit.to - edit.from);
  }
  return offset + shift;
}

// --- the editable element ---------------------------------------------------------------------------------------

const TAGS: Readonly<Record<string, string>> = {
  B: "b",
  STRONG: "b",
  I: "i",
  EM: "i",
  U: "u",
  S: "s",
  MARK: "mark",
  CODE: "code",
  UL: "ul",
  OL: "ol",
  LI: "li",
};

const escaped = (text: string) =>
  text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

/** A line break at the very end shows no new line in a browser until another one follows it. */
const LAST_BREAK = /<br>((?:<\/[a-z]+>)*)$/;

/**
 * Holds the address of a link where a page is shown. It is no link to the browser, so no press, key or drag of
 * anything in a page leads the window away (KB/AD-10); {@link linksIn} is how a person gets to it.
 */
export const LINK_ATTRIBUTE = "data-link";

function disarmLinks(root: DocumentFragment): void {
  for (const link of root.querySelectorAll("a")) {
    const words = document.createElement("span");
    words.setAttribute(LINK_ATTRIBUTE, link.getAttribute("href") ?? "");
    words.append(...link.childNodes);
    link.replaceWith(words);
  }
}

/** The addresses in the words of a box, each once, as they are written there. */
export function linksIn(html: string): readonly string[] {
  if (!html.includes("<a ")) return [];
  const holder = document.createElement("template");
  holder.innerHTML = sanitizeHtml(html);
  const all = [...holder.content.querySelectorAll("a")].map(
    (link) => link.getAttribute("href") ?? "",
  );
  return [...new Set(all)].filter((address) => address !== "");
}

/** Puts the words into an editable (or shown) element. Only what the model's own allowlist lets through. */
export function showWords(root: HTMLElement, inner: string, editable: boolean): void {
  const safe = sanitizeHtml(inner);
  const holder = document.createElement("template");
  holder.innerHTML = editable ? safe.replace(LAST_BREAK, "<br><br>$1") : safe;
  disarmLinks(holder.content);
  root.replaceChildren(holder.content);
}

/** What the person sees in the element, as the page keeps it. */
export function readWords(root: Node): string {
  let out = "";
  const walk = (node: Node) => {
    for (const child of node.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) {
        out += escaped(child.nodeValue ?? "").replace(/\n/g, "<br>");
        continue;
      }
      if (!(child instanceof HTMLElement)) continue;
      if (child.tagName === "BR") {
        out += "<br>";
        continue;
      }
      const address = child.getAttribute(LINK_ATTRIBUTE);
      if (address !== null) {
        const href = escaped(address).replace(/"/g, "&quot;");
        out += `<a href="${href}">`;
        walk(child);
        out += "</a>";
        continue;
      }
      const tag = TAGS[child.tagName];
      if (tag !== undefined) {
        const kind =
          child.className === "todo" || child.className === "done" ? child.className : "";
        out += kind === "" ? `<${tag}>` : `<${tag} class="${kind}">`;
        walk(child);
        out += `</${tag}>`;
        continue;
      }
      // A keyboard that ends a line with a block instead of a break.
      if ((child.tagName === "DIV" || child.tagName === "P") && out !== "") out += "<br>";
      const only = child.childNodes.length === 1 && child.firstChild?.nodeName === "BR";
      if (!only) walk(child);
      // The break in an empty block only holds it open; at the very end it is the one that is dropped below.
      else if (child.nextSibling === null) out += "<br>";
    }
  };
  walk(root);
  return sanitizeHtml(out.replace(LAST_BREAK, "$1"));
}

/** The element's text in the coordinates carets are counted in: a break and a list item are one sign each. */
export function flatText(root: Node): string {
  let out = "";
  const walk = (node: Node) => {
    for (const child of node.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) out += child.nodeValue ?? "";
      else if (child.nodeName === "BR") out += "\n";
      else {
        if (/^(?:LI|DIV|P)$/.test(child.nodeName) && out !== "") out += "\n";
        walk(child);
      }
    }
  };
  walk(root);
  return out;
}

export interface CaretRange {
  readonly start: number;
  readonly end: number;
}

export function readCaret(root: HTMLElement): CaretRange | null {
  const selection = root.ownerDocument.getSelection();
  if (selection === null || selection.rangeCount === 0) return null;
  const range = selection.getRangeAt(0);
  if (!root.contains(range.startContainer) || !root.contains(range.endContainer)) return null;
  const upTo = (node: Node, offset: number) => {
    const before = root.ownerDocument.createRange();
    before.selectNodeContents(root);
    before.setEnd(node, offset);
    return flatText(before.cloneContents()).length;
  };
  return {
    start: upTo(range.startContainer, range.startOffset),
    end: upTo(range.endContainer, range.endOffset),
  };
}

function pointAt(root: HTMLElement, offset: number): readonly [Node, number] {
  let seen = 0;
  let found: readonly [Node, number] | null = null;
  let begun = false;
  const walk = (node: Node) => {
    for (const [index, child] of [...node.childNodes].entries()) {
      if (found !== null) return;
      if (child.nodeType === Node.TEXT_NODE) {
        const length = child.nodeValue?.length ?? 0;
        if (offset <= seen + length) found = [child, offset - seen];
        seen += length;
        begun ||= length > 0;
      } else if (child.nodeName === "BR") {
        if (offset <= seen) found = [node, index];
        seen += 1;
        begun = true;
      } else {
        if (/^(?:LI|DIV|P)$/.test(child.nodeName) && begun) seen += 1;
        walk(child);
      }
    }
  };
  walk(root);
  return found ?? [root, root.childNodes.length];
}

export function placeCaret(root: HTMLElement, { start, end }: CaretRange): void {
  const selection = root.ownerDocument.getSelection();
  if (selection === null) return;
  const range = root.ownerDocument.createRange();
  range.setStart(...pointAt(root, start));
  range.setEnd(...pointAt(root, end));
  selection.removeAllRanges();
  selection.addRange(range);
}

/** Puts plain text at the caret, its lines divided by breaks, and leaves the caret behind it. */
export function insertPlain(root: HTMLElement, text: string): void {
  const selection = root.ownerDocument.getSelection();
  if (selection === null || selection.rangeCount === 0) return;
  const range = selection.getRangeAt(0);
  if (!root.contains(range.commonAncestorContainer)) return;
  const at = readCaret(root)?.start ?? 0;
  range.deleteContents();
  const piece = root.ownerDocument.createDocumentFragment();
  const lines = text.replace(/\r\n?/g, "\n").split("\n");
  for (const [index, line] of lines.entries()) {
    if (index > 0) piece.append(root.ownerDocument.createElement("br"));
    if (line !== "") piece.append(line);
  }
  range.insertNode(piece);
  const end = at + lines.join("\n").length;
  // A break that is now the last thing needs its companion, or the caret has no line to stand on.
  if (flatText(root).length === end && lines[lines.length - 1] === "") {
    root.append(root.ownerDocument.createElement("br"));
  }
  placeCaret(root, { start: end, end });
}
