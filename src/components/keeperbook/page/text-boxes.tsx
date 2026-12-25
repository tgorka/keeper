import { memo, useLayoutEffect, useRef } from "react";
import { ELEMENT_ATTRIBUTE } from "@/lib/keeperbook/tools";
import { BAND_HEIGHT, type TextElement } from "@/lib/keeperbook/types";
import { cn } from "@/lib/utils";
import { WORDS_CLASS, wordStyle } from "./look";
import { showWords, splitWords } from "./words";

export interface TextBoxProps {
  readonly element: TextElement;
  readonly top: number;
  /** The text tool is in hand: a press on the box puts the caret in it. */
  readonly opens: boolean;
  onOpen(id: string, at: { readonly x: number; readonly y: number }): void;
  /** Its height in page units, or `null` when it is gone. */
  onHeight(id: string, height: number | null): void;
}

/** The words of a box as they are read. */
export const TextBox = memo(function TextBox({
  element,
  top,
  opens,
  onOpen,
  onHeight,
}: TextBoxProps) {
  const ref = useRef<HTMLDivElement>(null);
  const { id, html, w, size } = element;
  const words = splitWords(html);
  // biome-ignore lint/correctness/useExhaustiveDependencies: width and size change how the words wrap
  useLayoutEffect(() => {
    const root = ref.current;
    if (root === null) return;
    showWords(root, words.inner, false);
    onHeight(id, root.offsetHeight);
  }, [id, words.inner, words.bold, w, size, onHeight]);
  useLayoutEffect(() => () => onHeight(id, null), [id, onHeight]);
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: the keyboard's way to a box is Page contents
    // biome-ignore lint/a11y/noStaticElementInteractions: the words are read as they stand; only the text tool presses them
    <div
      ref={ref}
      {...{ [ELEMENT_ATTRIBUTE]: id }}
      className={cn(
        "absolute",
        WORDS_CLASS,
        opens ? "pointer-events-auto cursor-text" : "pointer-events-none",
      )}
      style={{
        ...wordStyle(element, words),
        left: element.x,
        top,
        width: w,
        minHeight: BAND_HEIGHT,
      }}
      onClick={(event) => {
        if (!opens) return;
        // An address in the words is for reading here, never a way out of the page.
        event.preventDefault();
        onOpen(id, { x: event.clientX, y: event.clientY });
      }}
    />
  );
});
