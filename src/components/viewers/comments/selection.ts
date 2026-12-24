/**
 * Passage selection extraction for HTML shadow roots, Source editors, and Markdown previews
 * (epic-open-and-read, story 1.4, CV/AD-9; C1-REQ-13).
 *
 * Loaded lazily on the first selection/comment interaction so `leaf-viewer` stays well within its
 * 30 KB chunk budget.
 */
import type { EditorView } from "@codemirror/view";
import { TEXT_RUN_ATTR } from "@/components/viewers/html-view";
import type { PassageAnchor, PassageSelection } from "@/lib/viewers/comment-types";

const MAX_SELECTOR_SEGMENTS = 4;
const SAFE_CSS_ID = /^[A-Za-z_][A-Za-z0-9_-]*$/;
const TEXT_RUN_CLASS = "keeper-html-text";

/** Format a passage anchor concisely for UI display and chat drafts. */
export function formatAnchor(anchor: PassageAnchor): string {
  if (anchor.kind === "selector") return anchor.selector;
  if (anchor.endLine !== undefined && anchor.endLine > anchor.line) {
    return `lines ${anchor.line}–${anchor.endLine}`;
  }
  return `line ${anchor.line}`;
}

function normalizeQuote(raw: string): string {
  return raw.trim();
}

function isSyntheticRunSpan(el: Element): boolean {
  return el.hasAttribute(TEXT_RUN_ATTR) || el.classList.contains(TEXT_RUN_CLASS);
}

/**
 * Derive a short CSS selector path to `node` inside an HTML shadow root (or container),
 * skipping synthetic `data-keeper-text-run` wrapper spans and stopping at the first safe `#id`.
 */
export function shortSelectorPath(node: Node, root: ShadowRoot | HTMLElement): string {
  let current: Element | null =
    node.nodeType === Node.ELEMENT_NODE ? (node as Element) : node.parentElement;

  while (current !== null && current !== root && isSyntheticRunSpan(current)) {
    current = current.parentElement;
  }

  const segments: string[] = [];
  while (current !== null && current !== root) {
    const id = current.getAttribute("id")?.trim() ?? "";
    if (id !== "" && SAFE_CSS_ID.test(id)) {
      segments.push(`#${id}`);
      break;
    }

    const tag = current.tagName.toLowerCase();
    const parent: ParentNode | null = current.parentNode;
    let sameTagCount = 0;
    let sameTagIndex = 0;
    if (parent !== null) {
      for (const child of Array.from(parent.children)) {
        if (child.tagName.toLowerCase() === tag) {
          sameTagCount += 1;
          if (child === current) sameTagIndex = sameTagCount;
        }
      }
    }
    segments.push(
      sameTagCount > 1 && sameTagIndex > 0 ? `${tag}:nth-of-type(${sameTagIndex})` : tag,
    );

    if (parent === root || parent === null || !(parent instanceof Element)) {
      break;
    }
    current = parent;
  }

  if (segments.length === 0) return "body";
  segments.reverse();
  return segments.slice(-MAX_SELECTOR_SEGMENTS).join(" > ");
}

interface ComposedStaticRange {
  readonly startContainer: Node;
  readonly startOffset: number;
  readonly endContainer: Node;
  readonly endOffset: number;
  readonly collapsed: boolean;
}

type SelectionWithComposed = Selection & {
  getComposedRanges?: (
    options?: { shadowRoots?: ShadowRoot[] } | ShadowRoot,
  ) => readonly ComposedStaticRange[];
};

type ShadowRootWithSelection = ShadowRoot & {
  getSelection?: () => Selection | null;
};

function readRangeInsideRoot(root: ShadowRoot, sel: Selection | null): Range | null {
  if (sel === null) return null;
  if (sel.rangeCount > 0) {
    const range = sel.getRangeAt(0);
    if (!range.collapsed && root.contains(range.startContainer)) {
      return range;
    }
  }
  const composedSel = sel as SelectionWithComposed;
  if (typeof composedSel.getComposedRanges === "function") {
    let staticRanges: readonly ComposedStaticRange[] = [];
    try {
      staticRanges = composedSel.getComposedRanges({ shadowRoots: [root] });
    } catch {
      try {
        // Older WebKit/Safari signature accepts rest shadowRoot arguments.
        staticRanges = composedSel.getComposedRanges(root);
      } catch {
        staticRanges = [];
      }
    }
    const first = staticRanges[0];
    if (
      first !== undefined &&
      !first.collapsed &&
      root.contains(first.startContainer) &&
      root.contains(first.endContainer)
    ) {
      try {
        const range = document.createRange();
        range.setStart(first.startContainer, first.startOffset);
        range.setEnd(first.endContainer, first.endOffset);
        if (!range.collapsed) return range;
      } catch {
        return null;
      }
    }
  }
  return null;
}

/**
 * Read the active non-empty text selection inside an HTML shadow root across Chromium, WebKit,
 * Firefox, and jsdom.
 */
export function readHtmlShadowSelection(
  root: ShadowRoot,
  selectionOverride?: Selection | null,
): PassageSelection | null {
  const shadowSel = (root as ShadowRootWithSelection).getSelection?.() ?? null;
  const range =
    readRangeInsideRoot(root, shadowSel) ??
    readRangeInsideRoot(root, selectionOverride ?? document.getSelection());
  if (range === null) return null;

  const quote = normalizeQuote(range.toString());
  if (quote === "") return null;

  return {
    quote,
    anchor: { kind: "selector", selector: shortSelectorPath(range.startContainer, root) },
    surface: "html",
  };
}

function lineAnchor(view: EditorView, from: number, to: number, lineOffset: number): PassageAnchor {
  const start = Math.max(0, Math.min(from, view.state.doc.length));
  const rawEnd = Math.max(start, Math.min(to, view.state.doc.length));
  const startLine = view.state.doc.lineAt(start).number + lineOffset;
  const endLineInfo = view.state.doc.lineAt(rawEnd);
  const adjustedEnd =
    rawEnd > start && endLineInfo.from === rawEnd ? Math.max(start, rawEnd - 1) : rawEnd;
  const endLine = view.state.doc.lineAt(adjustedEnd).number + lineOffset;
  return endLine > startLine
    ? { kind: "line", line: startLine, endLine }
    : { kind: "line", line: startLine };
}

/**
 * Read the active non-empty selection from a CodeMirror `EditorView` (Source or Markdown preview).
 * Supports both CodeMirror's own selection state and native DOM selections in read-only previews.
 */
export function readCodeMirrorSelection(
  view: EditorView,
  surface: "source" | "markdown",
  lineOffset = 0,
): PassageSelection | null {
  const main = view.state.selection.main;
  if (!main.empty) {
    const quote = normalizeQuote(view.state.doc.sliceString(main.from, main.to));
    if (quote !== "") {
      return {
        quote,
        anchor: lineAnchor(view, main.from, main.to, lineOffset),
        surface,
      };
    }
  }

  // Fallback for read-only Markdown Preview (`editable: false`), where pointer drags create a
  // native DOM selection inside `.cm-content` without updating CodeMirror's `selection.main`.
  const domSel = document.getSelection();
  if (domSel === null || domSel.rangeCount === 0) return null;
  const range = domSel.getRangeAt(0);
  if (range.collapsed || !view.contentDOM.contains(range.startContainer)) return null;

  const quote = normalizeQuote(range.toString());
  if (quote === "") return null;

  try {
    const posA = view.posAtDOM(range.startContainer, range.startOffset);
    const posB = view.posAtDOM(range.endContainer, range.endOffset);
    const from = Math.min(posA, posB);
    const to = Math.max(posA, posB);
    return {
      quote,
      anchor: lineAnchor(view, from, to, lineOffset),
      surface,
    };
  } catch {
    return null;
  }
}

/** Fallback for plain `<textarea>` editors (e.g. test doubles of `RawRenderedView`). */
export function readTextareaSelection(
  textarea: HTMLTextAreaElement,
  surface: "source" = "source",
): PassageSelection | null {
  const start = textarea.selectionStart ?? 0;
  const end = textarea.selectionEnd ?? 0;
  if (end <= start) return null;
  const value = textarea.value;
  const quote = normalizeQuote(value.slice(start, end));
  if (quote === "") return null;

  const startLine = value.slice(0, start).split("\n").length;
  const adjustedEnd = end > start && value[end - 1] === "\n" ? end - 1 : end;
  const endLine = value.slice(0, adjustedEnd).split("\n").length;

  return {
    quote,
    anchor:
      endLine > startLine
        ? { kind: "line", line: startLine, endLine }
        : { kind: "line", line: startLine },
    surface,
  };
}
