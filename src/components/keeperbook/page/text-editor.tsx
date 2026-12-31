/**
 * One text box while somebody types in it.
 *
 * The browser edits the element; every letter goes to the model at once, and what others type in the same box comes back
 * into the element around the caret. While a keyboard composes a word the element is left alone, or the word would
 * be broken off: what came meanwhile is merged when the word is done. `shown` is what the element
 * held when it and the model last met, which is what both sides are compared with.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { workBegan } from "@/lib/draft-writes";
import { KEPT } from "@/lib/field-marks";
import { newElementId } from "@/lib/keeperbook/format";
import { TEXT_SIZES } from "@/lib/keeperbook/page-style";
import { decodeText, htmlTokens, sanitizeHtml } from "@/lib/keeperbook/sanitize";
import { ELEMENT_ATTRIBUTE, type PageView } from "@/lib/keeperbook/tools";
import { BAND_HEIGHT, type PageModel, type TextElement } from "@/lib/keeperbook/types";
import { diffTokens } from "@/lib/keeperbook/words";
import { cn } from "@/lib/utils";
import { saysWhatItHolds } from "@/lib/work-at-close";
import { ChromeButton } from "./chrome-button";
import { FloatingBar } from "./floating-bar";
import type { PageHistory } from "./history";
import { pageColor, WORDS_CLASS, wordStyle } from "./look";
import { growthFor, topOf } from "./page-geometry";
import {
  type BoxWords,
  type CaretRange,
  flatText,
  insertPlain,
  joinWords,
  mergeWords,
  moveOffset,
  placeCaret,
  readCaret,
  readWords,
  sameWords,
  showWords,
  splitWords,
} from "./words";

export interface EditedBox {
  /** The box as it was when it was opened, or as it will be made with the first letter. */
  readonly element: TextElement;
  readonly isNew: boolean;
  /** Where it was tapped, in client coordinates; `null` puts the caret at the end. */
  readonly at: { readonly x: number; readonly y: number } | null;
}

const NEXT_SIZE: Readonly<Record<TextElement["size"], TextElement["size"]>> = {
  body: "large",
  large: "small",
  small: "body",
};

interface CaretDocument {
  caretPositionFromPoint?(
    x: number,
    y: number,
  ): { readonly offsetNode: Node; readonly offset: number } | null;
  caretRangeFromPoint?(x: number, y: number): Range | null;
}

function caretAtPoint(root: HTMLElement, x: number, y: number): boolean {
  const source = document as unknown as CaretDocument;
  const position = source.caretPositionFromPoint?.(x, y);
  const old = position ? null : source.caretRangeFromPoint?.(x, y);
  const node = position?.offsetNode ?? old?.startContainer;
  const offset = position?.offset ?? old?.startOffset;
  if (node === undefined || offset === undefined || !root.contains(node)) return false;
  document.getSelection()?.collapse(node, offset);
  return true;
}

interface RemovedContext {
  readonly prefix: readonly string[];
  readonly suffix: readonly string[];
}

/** Maps a `flatText` caret offset to its token boundary in `htmlTokens(inner)`. */
function tokenIndexAtCaret(tokens: readonly string[], flatOffset: number): number {
  let seen = 0;
  for (let i = 0; i < tokens.length; i += 1) {
    if (seen >= flatOffset) return i;
    const tok = tokens[i];
    if (tok.startsWith("<")) {
      if (/^<br\b/i.test(tok) || (seen > 0 && /^<li\b/i.test(tok))) seen += 1;
    } else if (tok.startsWith("&")) {
      seen += decodeText(tok).length;
    } else {
      seen += tok.length;
    }
  }
  return tokens.length;
}

const sameSlice = (a: readonly string[], start: number, b: readonly string[]): boolean =>
  start >= 0 && start + b.length <= a.length && b.every((tok, i) => a[start + i] === tok);

function lastTokenMatch(
  haystack: readonly string[],
  needle: readonly string[],
  limit = haystack.length,
): number {
  if (needle.length === 0) return -1;
  for (let i = Math.min(limit, haystack.length) - needle.length; i >= 0; i -= 1) {
    if (sameSlice(haystack, i, needle)) return i;
  }
  return -1;
}

/**
 * Prefix and suffix of a removed box still sitting in the DOM while composition continues into
 * the replacement box holding `movedInner`. Uses `htmlTokens` so tags, entities, and surrogate
 * pairs are never split, and anchors ambiguous edits to `caretFlatOffset` when available.
 */
function removedContext(
  beforeInner: string,
  shownInner: string,
  movedInner: string,
  caretFlatOffset: number | null,
): RemovedContext {
  const beforeTokens = htmlTokens(beforeInner);
  const shownTokens = htmlTokens(shownInner);
  const movedTokens = htmlTokens(movedInner);
  const caretToken =
    caretFlatOffset === null ? null : tokenIndexAtCaret(shownTokens, caretFlatOffset);
  let editStart: number;
  let editEnd: number;
  if (beforeInner !== shownInner) {
    let rawHead = 0;
    while (
      rawHead < beforeTokens.length &&
      rawHead < shownTokens.length &&
      beforeTokens[rawHead] === shownTokens[rawHead]
    ) {
      rawHead += 1;
    }
    let rawTail = 0;
    while (
      rawTail < beforeTokens.length &&
      rawTail < shownTokens.length &&
      beforeTokens[beforeTokens.length - 1 - rawTail] ===
        shownTokens[shownTokens.length - 1 - rawTail]
    ) {
      rawTail += 1;
    }
    const shorter = Math.min(beforeTokens.length, shownTokens.length);
    const minHead = Math.max(0, shorter - rawTail);
    const maxHead = Math.min(rawHead, shorter);
    let head = maxHead;
    if (caretToken !== null && minHead < maxHead) {
      const target =
        shownTokens.length >= beforeTokens.length
          ? caretToken - (shownTokens.length - beforeTokens.length)
          : caretToken;
      head = Math.max(minHead, Math.min(maxHead, target));
    }
    const tail = Math.min(rawTail, beforeTokens.length - head, shownTokens.length - head);
    editStart = head;
    editEnd = shownTokens.length - tail;
    const edited = shownTokens.slice(editStart, editEnd);
    if (
      movedTokens.length > edited.length &&
      sameSlice(movedTokens, movedTokens.length - edited.length, edited)
    ) {
      const extraLeft = movedTokens.slice(0, movedTokens.length - edited.length);
      if (sameSlice(shownTokens, editStart - extraLeft.length, extraLeft)) {
        editStart -= extraLeft.length;
      }
    } else if (movedTokens.length > edited.length && sameSlice(movedTokens, 0, edited)) {
      const extraRight = movedTokens.slice(edited.length);
      if (sameSlice(shownTokens, editEnd, extraRight)) {
        editEnd += extraRight.length;
      }
    }
  } else {
    let at = -1;
    if (caretToken !== null) {
      let limit = caretToken;
      while (limit < shownTokens.length && /^<\/[a-z]+>$/i.test(shownTokens[limit])) limit += 1;
      at = lastTokenMatch(shownTokens, movedTokens, limit);
    }
    if (at < 0) at = lastTokenMatch(shownTokens, movedTokens);
    if (at >= 0) {
      editStart = at;
      editEnd = at + movedTokens.length;
    } else {
      editStart = caretToken ?? shownTokens.length;
      editEnd = editStart;
    }
  }
  return { prefix: shownTokens.slice(0, editStart), suffix: shownTokens.slice(editEnd) };
}

function stripRemoved(words: BoxWords, removed: RemovedContext | null): BoxWords {
  if (removed === null) return words;
  const tokens = htmlTokens(words.inner);
  const { prefix, suffix } = removed;
  let front = 0;
  while (front < prefix.length && front < tokens.length && tokens[front] === prefix[front]) {
    front += 1;
  }
  let back = 0;
  while (
    back < suffix.length &&
    back < tokens.length - front &&
    tokens[tokens.length - 1 - back] === suffix[suffix.length - 1 - back]
  ) {
    back += 1;
  }
  return { ...words, inner: tokens.slice(front, tokens.length - back).join("") };
}

function addedInner(before: string, now: string): string {
  return diffTokens(htmlTokens(before), htmlTokens(now))
    .flatMap(({ insert }) => insert)
    .join("");
}

export interface TextEditorProps {
  readonly box: EditedBox;
  readonly model: PageModel;
  readonly history: PageHistory;
  /** Only so that the bar follows the page. */
  readonly view: PageView | null;
  /** Where the bar of the box is drawn: over the page, not in it. */
  readonly chrome: HTMLElement;
  /** Height below which the bar may stand, in pixels of `chrome`. */
  readonly clearTop: number;
  readonly clearFoot?: number;
  /** Holds, while the box is open, what ends the writing in it. */
  readonly commit: { current: (() => void) | null };
  /** The words go on in a box with another id. */
  onId(id: string): void;
  onTouch(id: string): void;
  onHeight(id: string, height: number | null): void;
  onDone(): void;
}

export function TextEditor(props: TextEditorProps) {
  const { box, model, chrome, clearTop, clearFoot, view, commit } = props;
  const ref = useRef<HTMLDivElement>(null);
  const bar = useRef<HTMLDivElement>(null);
  const [element, setElement] = useState(box.element);
  const [style, setStyle] = useState(() => splitWords(box.element.html));
  const [empty, setEmpty] = useState(box.element.html === "");
  const [doc, setDoc] = useState(model.doc);

  // Everything below is told by the browser between two renders, so it lives in one ref.
  const live = useRef({
    element: box.element,
    onPage: !box.isNew,
    shown: splitWords(box.element.html),
    style: { bold: false, italic: false },
    composing: false,
    /** The words when the keyboard began to compose, and whether somebody took the box away since. */
    before: null as BoxWords | null,
    gone: false,
    /** Prefix and suffix of a removed box still in the DOM until composition ends. */
    removed: null as RemovedContext | null,
    /** Where the caret stood when the keyboard went to the bar. */
    caret: null as CaretRange | null,
    ended: false,
    props,
  });
  live.current.props = props;

  // A word the keyboard still composes is not on the page yet.
  useEffect(
    () => saysWhatItHolds(() => (live.current.composing ? [{ key: model, kind: "page" }] : [])),
    [model],
  );

  const draw = useCallback((words: BoxWords) => {
    const root = ref.current;
    if (root === null) return;
    const state = live.current;
    const focused = root.ownerDocument.activeElement === root;
    const caret = focused ? readCaret(root) : state.caret;
    const before = flatText(root);
    showWords(root, words.inner, true);
    if (caret !== null) {
      const after = flatText(root);
      const moved = {
        start: moveOffset(before, after, caret.start),
        end: moveOffset(before, after, caret.end),
      };
      if (focused) placeCaret(root, moved);
      else state.caret = moved;
    }
    state.shown = words;
    state.style = { bold: words.bold, italic: words.italic };
    setStyle(words);
    setEmpty(flatText(root) === "");
  }, []);

  /** Sends what the element holds now, and takes in what others have written. */
  const sync = useCallback(() => {
    const root = ref.current;
    const state = live.current;
    // A box that is gone waits for the word: only then is it known whether anything was written.
    if (root === null || state.ended || (state.gone && state.composing)) return;
    const mine: BoxWords = { ...state.style, inner: readWords(root) };
    setEmpty(flatText(root) === "");
    const { model: page, history: steps, onTouch, onHeight } = state.props;
    const now = page.doc.elements.get(state.element.id);
    if (state.onPage && now?.type === "text") {
      const base = stripRemoved(state.shown, state.removed);
      const curr = stripRemoved(mine, state.removed);
      const merged = mergeWords(base, curr, splitWords(now.html));
      const html = joinWords(merged);
      state.shown = mine;
      if (html !== now.html) {
        const bottom = topOf(page.doc, now) + root.offsetHeight;
        steps.typed(now.id, () =>
          page.apply([{ kind: "text", id: now.id, html }, ...growthFor(page.doc, bottom)]),
        );
        onTouch(now.id);
      }
      if (!state.composing) {
        state.removed = null;
        if (!sameWords(merged, mine)) draw(merged);
      }
    } else if (state.onPage && sameWords(mine, (state.gone ? state.before : null) ?? state.shown)) {
      // Somebody took the box away and nothing was written since: it stays away.
      state.removed = null;
      state.ended = true;
      state.props.onDone();
      return;
    } else {
      const fresh: BoxWords =
        state.removed === null
          ? mine
          : {
              ...mine,
              inner: sanitizeHtml(
                addedInner(
                  stripRemoved(state.before ?? state.shown, state.removed).inner,
                  stripRemoved(mine, state.removed).inner,
                ),
              ),
            };
      if (fresh.inner !== "") {
        // The first letter makes the box. One that somebody took away meanwhile comes back under a new id.
        const oldId = state.element.id;
        const id = state.onPage ? newElementId() : oldId;
        const made: TextElement = { ...state.element, id, rev: 1, html: joinWords(fresh) };
        const bottom = topOf(page.doc, made) + root.offsetHeight;
        steps.typed(id, () =>
          page.apply([{ kind: "add", elements: [made] }, ...growthFor(page.doc, bottom)]),
        );
        if (id !== oldId) {
          onHeight(oldId, null);
          state.props.onId(id);
        }
        state.element = made;
        state.onPage = true;
        state.gone = false;
        state.removed = null;
        state.shown = fresh;
        setElement(made);
        if (!sameWords(fresh, mine) && !state.composing) draw(fresh);
        onTouch(id);
      } else if (state.onPage) {
        state.removed = null;
        state.ended = true;
        state.props.onDone();
        return;
      } else {
        state.shown = mine;
      }
    }
    onHeight(state.element.id, root.offsetHeight);
  }, [draw]);

  const finish = useCallback(() => {
    const state = live.current;
    if (state.ended) return;
    state.composing = false;
    sync();
    state.ended = true;
    const { model: page, history: steps, onDone } = state.props;
    const now = page.doc.elements.get(state.element.id);
    if (state.onPage && now?.type === "text" && now.html === "") {
      steps.typed(now.id, () => page.apply({ kind: "remove", ids: [now.id] }));
    }
    steps.pause();
    onDone();
  }, [sync]);

  const restyle = useCallback(
    (which: "bold" | "italic") => {
      const state = live.current;
      state.style = { ...state.style, [which]: !state.style[which] };
      setStyle((words) => ({ ...words, ...state.style }));
      state.props.history.pause();
      sync();
      state.props.history.pause();
    },
    [sync],
  );

  const change = useCallback((next: Partial<TextElement>) => {
    const state = live.current;
    const now = state.props.model.doc.elements.get(state.element.id);
    if (state.onPage && now?.type === "text") {
      state.props.model.apply({ kind: "replace", elements: [{ ...now, ...next }] });
    }
    state.element = { ...state.element, ...next };
    setElement((present) => ({ ...present, ...next }));
  }, []);

  // The element, its first words and its caret.
  useLayoutEffect(() => {
    const root = ref.current;
    if (root === null) return;
    const state = live.current;
    draw(splitWords(state.element.html));
    root.focus({ preventScroll: true });
    const { at } = state.props.box;
    if (at === null || !caretAtPoint(root, at.x, at.y)) {
      const end = Math.max(0, flatText(root).length);
      placeCaret(root, { start: end, end });
    }
    state.props.onHeight(state.element.id, root.offsetHeight);
  }, [draw]);

  // What happens to the page while the box is open.
  useEffect(
    () =>
      model.subscribe((change) => {
        setDoc(change.doc);
        const state = live.current;
        if (state.ended || !state.onPage) return;
        if (change.origin === "local") {
          // Sent letters of this box went into a box of their own while a word was being composed: follow into it.
          const oldId = state.element.id;
          const movedTo = state.composing ? change.taken?.get(oldId) : undefined;
          const next = movedTo === undefined ? undefined : change.doc.elements.get(movedTo);
          if (next?.type !== "text") return;
          const root = ref.current;
          const caret = root === null ? null : (readCaret(root)?.end ?? null);
          state.removed = removedContext(
            state.before?.inner ?? state.shown.inner,
            state.shown.inner,
            splitWords(next.html).inner,
            caret,
          );
          state.element = next;
          state.gone = false;
          state.before = state.shown;
          setElement(next);
          state.props.onHeight(oldId, null);
          state.props.onId(next.id);
          return;
        }
        const now = change.doc.elements.get(state.element.id);
        // Taken back, or taken away by somebody. A word that is being composed is still written, in a new box.
        if (now === undefined && state.composing) {
          if (!state.gone && state.removed !== null) state.before = state.shown;
          state.gone = true;
        } else if (now === undefined) {
          state.removed = null;
          state.ended = true;
          state.props.onDone();
        }
        if (now?.type !== "text") return;
        state.gone = false;
        state.element = now;
        setElement(now);
        const root = ref.current;
        if (state.composing || root === null) return;
        const mine: BoxWords = { ...state.style, inner: readWords(root) };
        const merged = mergeWords(state.shown, mine, splitWords(now.html));
        if (!sameWords(merged, mine)) draw(merged);
        state.shown = splitWords(now.html);
      }),
    [model, draw],
  );

  // React rewrites these events; the browser's own are needed.
  useEffect(() => {
    const root = ref.current;
    if (root === null) return;
    const plain = (text: string) => {
      insertPlain(root, text);
      sync();
    };
    const step = (undo: boolean) => {
      const { history: steps } = live.current.props;
      if (undo) steps.undo();
      else steps.redo();
    };
    const toBar = () => {
      live.current.caret = readCaret(root);
      bar.current?.querySelector("button")?.focus();
    };
    const inList = () => {
      const node = root.ownerDocument.getSelection()?.anchorNode;
      const parent = node instanceof Element ? node : node?.parentElement;
      return parent?.closest("li") != null && root.contains(parent);
    };
    const on = <K extends keyof HTMLElementEventMap>(
      type: K,
      listener: (event: HTMLElementEventMap[K]) => void,
    ) => {
      root.addEventListener(type, listener);
      return () => root.removeEventListener(type, listener);
    };
    const stops = [
      on("beforeinput", (event) => {
        const { inputType } = event;
        if (inputType === "insertParagraph" || inputType === "insertLineBreak") {
          if (inList() || !event.cancelable || event.isComposing) return;
          event.preventDefault();
          plain("\n");
        } else if (inputType === "insertFromDrop" || inputType === "insertFromPaste") {
          event.preventDefault();
          plain(event.dataTransfer?.getData("text/plain") ?? event.data ?? "");
        } else if (inputType === "historyUndo" || inputType === "historyRedo") {
          event.preventDefault();
          step(inputType === "historyUndo");
        } else if (inputType.startsWith("format")) {
          event.preventDefault();
          if (inputType === "formatBold") restyle("bold");
          if (inputType === "formatItalic") restyle("italic");
        }
      }),
      on("input", () => sync()),
      on("compositionstart", () => {
        // The word is the keyboard's until it is done: nobody else can tell keeper of it.
        workBegan();
        live.current.composing = true;
        live.current.removed = null;
        live.current.gone =
          live.current.onPage &&
          live.current.props.model.doc.elements.get(live.current.element.id)?.type !== "text";
        live.current.before = { ...live.current.style, inner: readWords(root) };
      }),
      on("compositionend", () => {
        live.current.composing = false;
        sync();
      }),
      on("paste", (event) => {
        // A picture is the page's; its listener takes it from here.
        const text = event.clipboardData?.getData("text/plain") ?? "";
        if (text === "" && (event.clipboardData?.files.length ?? 0) > 0) return;
        event.preventDefault();
        event.stopPropagation();
        if (text !== "") plain(text);
      }),
      on("keydown", (event) => {
        if (event.isComposing) return;
        const command = event.ctrlKey || event.metaKey;
        const key = event.key.toLowerCase();
        if (event.key === "Escape" || (command && event.key === "Enter")) finish();
        else if (command && key === "b") restyle("bold");
        else if (command && key === "i") restyle("italic");
        else if (command && (key === "z" || key === "y")) step(key === "z" && !event.shiftKey);
        else if (event.key === "Tab" && !event.shiftKey && !command && !event.altKey) toBar();
        else return;
        event.preventDefault();
      }),
      on("focus", () => {
        const { caret } = live.current;
        live.current.caret = null;
        if (caret !== null) placeCaret(root, caret);
      }),
      on("blur", (event) => {
        // Another window in front ends nothing, and the bar of the box belongs to it.
        if (inBar(event.relatedTarget)) live.current.caret ??= readCaret(root);
        else if (root.ownerDocument.hasFocus()) finish();
      }),
    ];
    return () => {
      for (const stop of stops) stop();
    };
  }, [sync, finish, restyle]);

  // Closed from outside, with the last letters still in the element.
  useLayoutEffect(() => {
    commit.current = finish;
    return () => {
      if (commit.current === finish) commit.current = null;
      live.current.composing = false;
      sync();
    };
  }, [sync, finish, commit]);

  const size = TEXT_SIZES[element.size].size;
  return (
    <>
      {/* biome-ignore lint/a11y/useSemanticElements: only an editable element keeps links, bold and wrapped lines */}
      <div
        {...KEPT}
        ref={ref}
        {...{ [ELEMENT_ATTRIBUTE]: element.id }}
        contentEditable
        role="textbox"
        tabIndex={0}
        aria-multiline="true"
        aria-label="Text box"
        aria-placeholder="Type here"
        aria-description="Tab leads to bold, italic and text size."
        spellCheck
        autoCapitalize="sentences"
        data-empty={empty || undefined}
        // The pen draws everywhere else; in here it may write words, as the system offers it.
        {...{ writingsuggestions: "true" }}
        className={cn(
          "pointer-events-auto absolute z-10 cursor-text select-text outline-2 outline-(--kb-ink-blue) outline-offset-4 [touch-action:auto]",
          "data-[empty]:before:pointer-events-none data-[empty]:before:absolute data-[empty]:before:text-(--kb-dim) data-[empty]:before:content-['Type_here']",
          WORDS_CLASS,
        )}
        style={{
          ...wordStyle(element, style),
          left: element.x,
          top: topOf(doc, element),
          width: element.w,
          minHeight: BAND_HEIGHT,
          caretColor: pageColor("ink"),
        }}
      />
      {createPortal(
        <FloatingBar
          label="Text box"
          target={ref}
          clearTop={clearTop}
          clearFoot={clearFoot}
          follow={[view, doc, element, empty]}
          data-text-bar=""
          ref={bar}
          onKeyDown={(event) => {
            if (event.key !== "Tab" || !event.shiftKey) return;
            event.preventDefault();
            const root = ref.current;
            const { caret } = live.current;
            root?.focus({ preventScroll: true });
            // Taking the focus may move the caret, so it is put back afterwards.
            if (root !== null && caret !== null) placeCaret(root, caret);
          }}
          onBlur={(event) => {
            const next = event.relatedTarget;
            if (!document.hasFocus() || inBar(next) || next === ref.current) return;
            finish();
          }}
        >
          <ChromeButton
            label="Bold"
            pressed={style.bold}
            onPointerDown={keepFocus}
            onClick={() => restyle("bold")}
          >
            <span className="font-semibold">B</span>
          </ChromeButton>
          <ChromeButton
            label="Italic"
            pressed={style.italic}
            onPointerDown={keepFocus}
            onClick={() => restyle("italic")}
          >
            <span className="italic">I</span>
          </ChromeButton>
          <ChromeButton
            label={`Text size, ${size}`}
            onPointerDown={keepFocus}
            onClick={() => change({ size: NEXT_SIZE[element.size] })}
          >
            <span className="font-mono text-xs tabular-nums">{size}</span>
          </ChromeButton>
          <ChromeButton label="Done" onPointerDown={keepFocus} onClick={finish}>
            Done
          </ChromeButton>
        </FloatingBar>,
        chrome,
      )}
    </>
  );
}

const inBar = (target: EventTarget | null) =>
  target instanceof Element && target.closest("[data-text-bar]") !== null;

/** A press on the bar leaves the caret and the keyboard where they are. */
function keepFocus(event: React.PointerEvent | React.MouseEvent): void {
  event.preventDefault();
}
