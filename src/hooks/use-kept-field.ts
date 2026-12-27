/**
 * What is typed into a form before it is sent or saved: it is on this device once keeper quits or locks, and is then among the
 * unsaved texts of whoever typed it (`kept-drafts.ts`, `kept-texts.ts`). While the person types nothing is written.
 */
import { type RefObject, useCallback, useEffect, useRef } from "react";
import { isHeldInDrafts, settleDraft, takeDraft, useKeptDraft } from "@/lib/kept-drafts";
import { HeldWords, turnNow } from "@/lib/kept-texts";
import { KEPT } from "@/lib/typed-fields";

export interface TypedText {
  /** What it belongs to, as no other text does: the same for as long as the editor is there. */
  of: string;
  /** What the person reads above it in the list of unsaved texts. */
  name: string;
  /** What stands in the field; `null` once it was saved, sent or given up. */
  text: string | null;
  /** What stands there where nothing was typed. */
  base?: string;
  /** Its words wait elsewhere in this page when the editor goes. */
  goesOn?: boolean;
}

export interface KeptField {
  /** For the field itself: somebody answers for what is typed there. */
  field: typeof KEPT;
  /** What stands here was saved, sent or given up: also said after the editor went with it. */
  settle(): void;
}

interface Held {
  words: HeldWords;
  version: number;
  text: string;
}

/** `putBack` takes what was typed here before a link led away. */
export function useKeptField(typed: TypedText, putBack?: (text: string) => void): KeptField {
  const { of, name, text, base = "", goesOn = false } = typed;
  const latest = useRef({ ...typed, putBack });
  latest.current = { ...typed, putBack };
  const held = useRef<Held | null>(null);
  /** What was typed when the editor went. */
  const gone = useRef<Held | null>(null);
  /** What was settled and stands here still: it is nobody's to keep. */
  const over = useRef<string | null>(null);
  if (over.current !== text) over.current = null;
  const isTyped = text !== null && text !== base && over.current === null;

  /** The value that has the words from now on, and their version. */
  const hold = useCallback((words: string): Held => {
    const last = held.current;
    if (last?.text === words) return last;
    held.current = {
      words: last?.words ?? new HeldWords("typed", latest.current.of, () => latest.current.name),
      version: (last?.version ?? 0) + 1,
      text: words,
    };
    return held.current;
  }, []);
  const bind = useKeptDraft(
    () => (isTyped ? { key: of, name, base, ...hold(text) } : null),
    goesOn ? "never" : false,
  );

  const settle = useCallback(() => {
    const last = held.current ?? gone.current;
    held.current = null;
    gone.current = null;
    over.current = latest.current.text;
    if (last !== null) settleDraft(last.words, last.version);
  }, []);

  const wasTyped = useRef(false);
  useEffect(() => {
    if (isTyped) {
      // Its words are of whoever works here now, whatever is known of them by then.
      bind();
      void hold(latest.current.text ?? "").words.turn;
    } else if (wasTyped.current && held.current !== null) settle();
    wasTyped.current = isTyped;
  }, [isTyped, bind, hold, settle]);

  const claimant = useRef({});
  useEffect(() => {
    const { putBack } = latest.current;
    const kept = putBack === undefined ? null : takeDraft(of, claimant.current);
    if (kept !== null) {
      held.current = { words: kept.words, version: kept.version, text: kept.text };
      putBack?.(kept.text);
    }
    return () => {
      const last = held.current;
      if (last === null || isHeldInDrafts(last.words)) return;
      held.current = null;
      gone.current = last;
      const { goesOn } = latest.current;
      if (goesOn && last.words.turn === turnNow()) settleDraft(last.words, last.version);
      else last.words.loosen();
    };
  }, [of]);

  return { field: KEPT, settle };
}

/** {@link useKeptField} for one of several texts of a form. `isOver` is set before the form goes with all of them settled. */
export function KeepsText({
  isOver,
  putBack,
  ...typed
}: TypedText & { isOver: RefObject<boolean>; putBack?: (text: string) => void }) {
  const { settle } = useKeptField(typed, putBack);
  useEffect(
    () => () => {
      if (isOver.current) settle();
    },
    [isOver, settle],
  );
  return null;
}
