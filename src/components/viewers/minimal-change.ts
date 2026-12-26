/**
 * Minimal-diff external content adoption for CodeMirror views (story 1.5, C1-REQ-18).
 *
 * Replacing `[0, doc.length]` on an external file refresh collapses every selection
 * and can jump the scroll position. Computing the single minimal changed span lets
 * CodeMirror map untouched selections through the change natively and keeps the
 * scroll position pinned where the reader left it.
 */
import type { Extension } from "@codemirror/state";
import type { EditorView } from "@codemirror/view";

export interface MinimalTextChange {
  from: number;
  to: number;
  insert: string;
}

function isHighSurrogate(code: number): boolean {
  return code >= 0xd800 && code <= 0xdbff;
}

function isLowSurrogate(code: number): boolean {
  return code >= 0xdc00 && code <= 0xdfff;
}

/** Single minimal `[from, to) -> insert` change turning `prev` into `next`, or `null` when equal. */
export function minimalTextChange(prev: string, next: string): MinimalTextChange | null {
  if (prev === next) return null;

  let start = 0;
  const minLen = Math.min(prev.length, next.length);
  while (start < minLen && prev.charCodeAt(start) === next.charCodeAt(start)) {
    start += 1;
  }
  // Never split a UTF-16 surrogate pair at the start boundary.
  if (start > 0 && isHighSurrogate(prev.charCodeAt(start - 1))) {
    start -= 1;
  }

  let prevEnd = prev.length;
  let nextEnd = next.length;
  while (
    prevEnd > start &&
    nextEnd > start &&
    prev.charCodeAt(prevEnd - 1) === next.charCodeAt(nextEnd - 1)
  ) {
    prevEnd -= 1;
    nextEnd -= 1;
  }
  // Never split a UTF-16 surrogate pair at the end boundary.
  if (
    prevEnd < prev.length &&
    nextEnd < next.length &&
    isLowSurrogate(prev.charCodeAt(prevEnd)) &&
    prevEnd > start &&
    nextEnd > start
  ) {
    prevEnd += 1;
    nextEnd += 1;
  }

  return {
    from: start,
    to: prevEnd,
    insert: next.slice(start, nextEnd),
  };
}

/**
 * Adopt `next` into `view` using a minimal diff while keeping scroll position
 * and untouched selections intact.
 */
export function applyCodeMirrorExternalContent(view: EditorView, next: string): boolean {
  const prev = view.state.doc.toString();
  const change = minimalTextChange(prev, next);
  if (change === null) return false;

  const scroller = view.scrollDOM;
  const scrollTop = scroller.scrollTop;
  const scrollLeft = scroller.scrollLeft;
  const host = view.dom.parentElement;
  const hostScrollTop = host?.scrollTop ?? 0;
  const hostScrollLeft = host?.scrollLeft ?? 0;

  view.dispatch({ changes: change });

  scroller.scrollTop = scrollTop;
  scroller.scrollLeft = scrollLeft;
  if (host !== null) {
    host.scrollTop = hostScrollTop;
    host.scrollLeft = hostScrollLeft;
  }
  return true;
}

/**
 * The caret's own line stays over the room under the text (its bottom padding), in which a surface may let
 * the text go out, as the River's stone does. Asked for at each scroll to the caret.
 */
export const footRoom = (view: typeof import("@codemirror/view")): Extension =>
  view.EditorView.scrollMargins.of(({ contentDOM }) => ({
    bottom: Number.parseFloat(getComputedStyle(contentDOM).paddingBottom) || 0,
  }));
