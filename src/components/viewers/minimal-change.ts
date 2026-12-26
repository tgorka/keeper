/**
 * Minimal-diff external content adoption for CodeMirror views (story 1.5, C1-REQ-18).
 *
 * Replacing `[0, doc.length]` on an external file refresh collapses every selection
 * and can jump the scroll position. Computing the single minimal changed span lets
 * CodeMirror map untouched selections through the change natively and keeps the
 * scroll position pinned where the reader left it.
 */
import type { Extension } from "@codemirror/state";
import type { EditorView, ViewUpdate } from "@codemirror/view";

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

/**
 * What stood at the top of the text stands there again when the editor becomes wider or narrower, as a file
 * between its two rooms on the River's map. The lines wrap anew then, so the same distance from the top is
 * another place in the text. Chromium anchors a scroll by itself; WebKit, which keeper's window is, does not.
 *
 * The box around the editor is what scrolls, in both of the file editors.
 */
export const holdsPlace = (view: typeof import("@codemirror/view")): Extension =>
  view.ViewPlugin.fromClass(
    class {
      /** The first character in sight, or `null` at the very top. */
      private at: number | null = null;
      private width = 0;
      private readonly box: HTMLElement | null;
      private readonly observer: ResizeObserver | null = null;
      constructor(private readonly editor: EditorView) {
        this.box = editor.dom.parentElement;
        this.box?.addEventListener("scroll", this.seen, { passive: true });
        if (this.box === null || typeof ResizeObserver === "undefined") return;
        this.observer = new ResizeObserver(this.resized);
        this.observer.observe(this.box);
      }
      update({ docChanged, changes }: ViewUpdate) {
        if (docChanged && this.at !== null) this.at = changes.mapPos(this.at);
      }
      destroy() {
        this.box?.removeEventListener("scroll", this.seen);
        this.observer?.disconnect();
      }
      private readonly seen = () => {
        this.editor.requestMeasure({
          key: this,
          read: () => {
            const { box, editor } = this;
            // Its width is another one already: this scroll is the browser's, and `resized` answers it.
            if (box === null || box.clientWidth !== this.width) return;
            const { left, top } = box.getBoundingClientRect();
            const inside = editor.contentDOM.getBoundingClientRect().left - left + 12;
            this.at =
              box.scrollTop === 0
                ? null
                : editor.posAtCoords({ x: left + inside, y: top + 4 }, false);
          },
        });
      };
      private readonly resized = () => {
        const width = this.box?.clientWidth ?? 0;
        // Out of sight it has no width, and comes back with the one it had.
        if (width === 0 || width === this.width) return;
        const begun = this.width !== 0;
        this.width = width;
        if (!begun || this.at === null) return;
        const { at, editor } = this;
        // Not within the observer: the editor has yet to measure its lines at this width.
        requestAnimationFrame(() => {
          if (!editor.dom.isConnected || at > editor.state.doc.length) return;
          editor.dispatch({
            effects: view.EditorView.scrollIntoView(at, { y: "start", yMargin: 0 }),
          });
        });
      };
    },
  );
