/**
 * keeper's keys while the companion is on screen and the focus is keeper's (design.md, keyboard map).
 * Inside T3's client every key is T3's; the shell hears F6, Shift+F6, F11 and Shift+F11 there.
 *
 * Alt is the app's own key on Linux alone, and AltGr, which writes ą and ł, is none (`chord.ts`). A key
 * that is held, or composes a letter, or is typed in a field, does nothing here, nor under a dialog, nor
 * while the map's list of places or its search stands over the view.
 */
import { useEffect, useRef } from "react";
import { linuxChords, readChord, underDialog } from "@/lib/chord";
import { viewIsUnderMap } from "@/lib/room/river-state";
import { open } from "./sidebar/acts";

export const isField = (target: EventTarget | null): boolean =>
  target instanceof HTMLElement &&
  (target.isContentEditable || target.matches("input, textarea, select"));

/** T3's own page for a new conversation, with nothing written in it. */
export const startNew = (): void => open({ prompt: "" });

export interface CompanionKeys {
  /** F6 and, back, Shift+F6. */
  round(back: boolean): void;
  b(): void;
  o(): void;
  t(): void;
  "/"(): void;
  j(): void;
}

const LETTERS = ["b", "o", "t", "/", "j"] as const;

export function useCompanionKeys(keys: CompanionKeys): void {
  const latest = useRef(keys);
  latest.current = keys;
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing || event.defaultPrevented || underDialog() || viewIsUnderMap()) return;
      const { key, shiftKey, altKey, ctrlKey, metaKey, repeat, target } = event;
      if (key === "F6" && !altKey && !ctrlKey && !metaKey) {
        event.preventDefault();
        // Held down in the client, it goes on being said here once the focus is back.
        if (!repeat) latest.current.round(shiftKey);
        return;
      }
      const { mod, option } = readChord(event);
      if (repeat || !linuxChords() || !mod || option || isField(target)) return;
      // On many keyboards the slash is written with Shift.
      if (shiftKey && key !== "/") return;
      const letter = LETTERS.find((one) => one === key.toLowerCase());
      if (letter === undefined) return;
      event.preventDefault();
      latest.current[letter]();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);
}
