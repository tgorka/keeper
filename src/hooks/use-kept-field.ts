/**
 * What is typed into a form before it is sent or saved: it is on this device once keeper quits or locks, and is then among the
 * unsaved texts of whoever typed it (`kept-drafts.ts`, `kept-texts.ts`). While the person types nothing is written.
 */
import {
  createContext,
  type RefObject,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
} from "react";
import { KEPT } from "@/lib/field-marks";
import { ofAccounts } from "@/lib/kept-accounts";
import { comesBack, goesOn, type Held } from "@/lib/kept-between";
import { isHeldInDrafts, settleDraft, takeDraft, useKeptDraft } from "@/lib/kept-drafts";
import { HeldWords, TYPED } from "@/lib/kept-texts";

export interface TypedText {
  /** What it belongs to, as no other text does. */
  of: string;
  /** What the person reads above it in the list of unsaved texts. */
  name: string;
  /** What stands in the field; `null` once it was saved, sent or given up. */
  text: string | null;
  /** What stands there where nothing was typed. */
  base?: string;
  /** The Matrix account it is for, by keeper's id. */
  account?: string;
  /** Its editor comes back, and with it these words (`kept-between.ts`). */
  comesBack?: boolean;
}

export interface KeptField {
  /** For the field itself: somebody answers for what is typed there. */
  field: typeof KEPT;
  /** What stands here was saved, sent or given up: also said after the editor went with it. */
  settle(): void;
}

/**
 * Whether the person gave up what stands in the form: whoever closes it at their word says so just before it goes, and every text of
 * the form is over with it. Without that a form that goes leaves what was kept of it among the unsaved texts.
 */
export const GivenUp = createContext<RefObject<boolean> | null>(null);

/** `putBack` takes what was typed here before a link led away. */
export function useKeptField(typed: TypedText, putBack?: (text: string) => void): KeptField {
  const { of, name, text, base = "", account } = typed;
  const isGivenUp = useContext(GivenUp);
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
    const { of, account } = latest.current;
    const last = held.current;
    const next =
      last?.text === words
        ? last
        : {
            words: last?.words ?? new HeldWords(TYPED, of, () => latest.current.name),
            version: (last?.version ?? 0) + 1,
            text: words,
          };
    if (account !== undefined) next.words.nodeId = ofAccounts([account]);
    held.current = next;
    return next;
  }, []);
  const comes = typed.comesBack === true;
  const bind = useKeptDraft(
    () => (isTyped ? { key: of, name, base, ...hold(text) } : null),
    comes ? "never" : false,
  );

  const settle = useCallback(() => {
    const last = held.current ?? gone.current;
    held.current = null;
    gone.current = null;
    over.current = latest.current.text;
    if (last !== null) settleDraft(last.words, last.version);
  }, []);

  const wasTyped = useRef(false);
  /** What stands here and is typed, for the moment in which the editor goes. */
  const typedNow = useRef<string | null>(null);
  useLayoutEffect(() => {
    typedNow.current = isTyped ? text : null;
  });
  // biome-ignore lint/correctness/useExhaustiveDependencies: another account's words are held anew
  useEffect(() => {
    if (isTyped) {
      // Its words are of whoever works here now, whatever is known of them by then.
      bind();
      void hold(latest.current.text ?? "").words.turn;
    } else if (wasTyped.current && held.current !== null) settle();
    wasTyped.current = isTyped;
  }, [isTyped, account, bind, hold, settle]);

  const claimant = useRef({});
  useEffect(() => {
    if (isGivenUp !== null) isGivenUp.current = false;
    const { putBack } = latest.current;
    if (comes) {
      held.current = comesBack(of);
    } else if (putBack !== undefined) {
      const kept = takeDraft(of, claimant.current);
      if (kept !== null) {
        held.current = { words: kept.words, version: kept.version, text: kept.text };
        putBack(kept.text);
      }
    }
    return () => {
      const last = comes && typedNow.current !== null ? hold(typedNow.current) : held.current;
      if (last === null || isHeldInDrafts(last.words)) return;
      held.current = null;
      if (isGivenUp?.current === true) return settleDraft(last.words, last.version);
      const { account } = latest.current;
      if (comes && account !== undefined) return goesOn(of, last, account);
      gone.current = last;
      last.words.loosen();
    };
  }, [of, comes, hold, isGivenUp]);

  return { field: KEPT, settle };
}

/** {@link useKeptField} for one of several texts of a form, where the field is somebody else's. */
export function KeepsText({ putBack, ...typed }: TypedText & { putBack?: (text: string) => void }) {
  useKeptField(typed, putBack);
  return null;
}
