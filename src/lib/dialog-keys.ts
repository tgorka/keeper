/**
 * The keys of what stands on the map and hears them on the window, a dialog above all: the focus may be on anything by then, also on
 * nothing. It lies there, mounted, while a view or the conversation covers the map (D-123). Nobody sees it then: a key is meant for what
 * they see, and `Escape` would take away what was typed in it. Whatever draws a dialog there hears its keys by this
 * (`dialog-keys.test.ts` reads the sources).
 */
import type { RefObject } from "react";

/** Where nobody can get at what stands there, though nothing floats over it: a native view on it gives way too (`agents-inside/slot.ts`). */
export const OUT_OF_REACH = "[inert], [data-sunk]";

/** Gives `hear` the keys pressed while `element` is in reach, until the answer is called; `capture`: before anything in the page hears them. */
export function keysInReach(
  element: RefObject<Element | null>,
  hear: (event: KeyboardEvent) => void,
  capture = true,
): () => void {
  const onKeyDown = (event: KeyboardEvent) => {
    if (element.current?.closest(OUT_OF_REACH) == null) hear(event);
  };
  window.addEventListener("keydown", onKeyDown, capture);
  return () => window.removeEventListener("keydown", onKeyDown, capture);
}

/** `Escape` is the dialog's alone, and `leave` is what it does there; `false`: the key is not taken. */
export const dialogEscape = (dialog: RefObject<Element | null>, leave: () => unknown) =>
  keysInReach(dialog, (event) => {
    if (event.key !== "Escape" || leave() === false) return;
    event.preventDefault();
    event.stopPropagation();
  });
