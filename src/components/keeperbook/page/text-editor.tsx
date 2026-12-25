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
import { newElementId } from "@/lib/keeperbook/format";
import { TEXT_SIZES } from "@/lib/keeperbook/page-style";
import { ELEMENT_ATTRIBUTE, type PageView } from "@/lib/keeperbook/tools";
import { BAND_HEIGHT, type PageModel, type TextElement } from "@/lib/keeperbook/types";
import { cn } from "@/lib/utils";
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
  /** Holds, while the box is open, what ends the writing in it. */
  readonly commit: { current: (() => void) | null };
  /** The words go on in a box with another id. */
  onId(id: string): void;
  onTouch(id: string): void;
  onHeight(id: string, height: number | null): void;
  /** The line with the caret stands between these heights of the window. */
  onCaretLine(top: number, bottom: number): void;
  onDone(): void;
}

export function TextEditor(props: TextEditorProps) {
  const { box, model, chrome, clearTop, view, commit } = props;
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
    /** Where the caret stood when the keyboard went to the bar. */
    caret: null as CaretRange | null,
    ended: false,
    props,
  });
  live.current.props = props;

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

  const tellCaret = useCallback(() => {
    const root = ref.current;
    const range = root?.ownerDocument.getSelection();
    if (!root || !range || range.rangeCount === 0) return;
    if (live.current.ended || root.ownerDocument.activeElement !== root) return;
    // A caret on an empty line has no box of its own; the last line of the element is where it is.
    const own = range.getRangeAt(0).getBoundingClientRect();
    const all = root.getBoundingClientRect();
    if (own.height > 0) live.current.props.onCaretLine(own.top, own.bottom);
    else live.current.props.onCaretLine(all.top, all.bottom);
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
      const merged = mergeWords(state.shown, mine, splitWords(now.html));
      const html = joinWords(merged);
      state.shown = mine;
      if (html !== now.html) {
        const bottom = topOf(page.doc, now) + root.offsetHeight;
        steps.typed(now.id, () =>
          page.apply([{ kind: "text", id: now.id, html }, ...growthFor(page.doc, bottom)]),
        );
        onTouch(now.id);
      }
      if (!sameWords(merged, mine) && !state.composing) draw(merged);
    } else if (state.onPage && sameWords(mine, (state.gone ? state.before : null) ?? state.shown)) {
      // Somebody took the box away and nothing was written since: it stays away.
      state.ended = true;
      state.props.onDone();
      return;
    } else if (mine.inner !== "") {
      // The first letter makes the box. One that somebody took away meanwhile comes back under a new id.
      const id = state.onPage ? newElementId() : state.element.id;
      const made: TextElement = { ...state.element, id, rev: 1, html: joinWords(mine) };
      const bottom = topOf(page.doc, made) + root.offsetHeight;
      steps.typed(id, () =>
        page.apply([{ kind: "add", elements: [made] }, ...growthFor(page.doc, bottom)]),
      );
      if (id !== state.element.id) state.props.onId(id);
      state.element = made;
      state.onPage = true;
      state.gone = false;
      state.shown = mine;
      setElement(made);
      onTouch(id);
    } else {
      state.shown = mine;
    }
    onHeight(state.element.id, root.offsetHeight);
    tellCaret();
  }, [draw, tellCaret]);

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
    tellCaret();
  }, [draw, tellCaret]);

  // What happens to the page while the box is open.
  useEffect(
    () =>
      model.subscribe((change) => {
        setDoc(change.doc);
        const state = live.current;
        if (state.ended || change.origin === "local" || !state.onPage) return;
        const now = change.doc.elements.get(state.element.id);
        // Taken back, or taken away by somebody. A word that is being composed is still written, in a new box.
        if (now === undefined && state.composing) state.gone = true;
        else if (now === undefined) {
          state.ended = true;
          state.props.onDone();
        }
        if (now?.type !== "text") return;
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
        live.current.composing = true;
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
      on("keyup", () => tellCaret()),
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
  }, [sync, finish, restyle, tellCaret]);

  // A keyboard that comes up or goes, and a window that is turned.
  useEffect(() => {
    const seen = window.visualViewport;
    seen?.addEventListener("resize", tellCaret);
    window.addEventListener("resize", tellCaret);
    return () => {
      seen?.removeEventListener("resize", tellCaret);
      window.removeEventListener("resize", tellCaret);
    };
  }, [tellCaret]);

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
