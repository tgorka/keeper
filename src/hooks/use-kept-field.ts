/**
 * What is typed into a form before it is sent or saved: it is on this device soon after the person pauses, and before the window goes
 * (`hand-over.ts`). It is offered among the unsaved texts of whoever typed it once no editor has it any more (`kept-drafts.ts`,
 * `kept-texts.ts`), unless it was saved, sent or given up: those end it, also where a write of it is still under way.
 */
import { createContext, type RefObject, useCallback, useContext, useEffect, useRef } from "react";
import { KEPT } from "@/lib/field-marks";
import { hasWords } from "@/lib/hand-over";
import { ofAccounts } from "@/lib/kept-accounts";
import { comesBack, goesOn, type Held } from "@/lib/kept-between";
import {
  isHeldInDrafts,
  isOvertaken,
  settleDraft,
  takeDraft,
  useKeptDraft,
} from "@/lib/kept-drafts";
import { HeldWords, TYPED } from "@/lib/kept-texts";

export interface TypedText {
  /** What it belongs to, as no other text does: also in which drive or for which account. */
  of: string;
  /** What the person reads above it in the list of unsaved texts. */
  name: string;
  /** What stands in the field; `null` once it was saved, sent or given up. */
  text: string | null;
  /** What stands there where nothing was typed; `null` while that is not known yet. */
  base?: string | null;
  /** The Matrix account it is for, by keeper's id. */
  account?: string;
  /** Its editor comes back, and with it these words (`kept-between.ts`). */
  comesBack?: boolean;
  /** The person chooses in the form itself what it belongs to: when `of` changes the text goes along, and is no other one. */
  goesAlong?: boolean;
}

export interface KeptField {
  /** For the field itself: somebody answers for what is typed there. */
  field: typeof KEPT;
  /** What stands here was saved, sent or given up: also said after the editor went with it. */
  settle(): void;
}

/**
 * Whether the person gave up what stands in the form: whoever closes it at their word says so just before it goes, and every text of
 * the form is over with it. Without that a form that goes leaves its texts among the unsaved ones.
 */
export const GivenUp = createContext<RefObject<boolean> | null>(null);

/** The text of a field for as long as it belongs to the same thing. */
interface One {
  of: string;
  name: string;
  base: string;
  account: string | undefined;
  /** What stands in the field, or stood there last. */
  text: string | null;
  /** The value that has the words, and what it has of them. */
  held: Held | null;
  /** What was typed when the editor went. */
  gone: Held | null;
  /** What was settled and stands here still: it is nobody's to keep. */
  over: string | null;
  wasTyped: boolean;
}

/** Whether somebody would miss what stands here: blanks alone are nothing, but for a text that was emptied. */
const isTyped = ({ text, base, over }: One): boolean =>
  text !== null && text !== base && text !== over && (text.trim() !== "" || base !== "");

/** The words that are typed here and not over, with the value that has them from now on and their version. */
function hold(one: One): Held | null {
  const { of, account, text } = one;
  if (text === null || !isTyped(one)) return null;
  const words = one.held?.words ?? new HeldWords(TYPED, of, () => one.name);
  const owner = account === undefined ? words.nodeId : ofAccounts([account]);
  // Told anew also where the words are the same, but of something else or somebody else by now.
  if (one.held?.text !== text || words.entryId !== of || words.nodeId !== owner) {
    one.held = { words, version: (one.held?.version ?? 0) + 1, text };
  }
  words.entryId = of;
  words.nodeId = owner;
  return one.held;
}

function settleOne(one: One) {
  const last = one.held ?? one.gone;
  one.held = null;
  one.gone = null;
  one.over = one.text;
  if (last !== null) settleDraft(last.words, last.version);
}

/** `putBack` takes what was typed here before a link led away, where what stands here is what it was typed over. */
export function useKeptField(typed: TypedText, putBack?: (text: string) => void): KeptField {
  const { of, name, text, account, goesAlong = false } = typed;
  const isKnown = typed.base !== null;
  const now = { of, name, text, account, base: typed.base ?? "" };
  const here = useRef<One | null>(null);
  if (here.current === null || (here.current.of !== of && !goesAlong)) {
    here.current = { ...now, held: null, gone: null, over: null, wasTyped: false };
  } else {
    Object.assign(here.current, now);
  }
  const one = here.current;
  if (one.over !== text) one.over = null;
  const isWritten = isTyped(one);

  const isGivenUp = useContext(GivenUp);
  const taker = useRef(putBack);
  taker.current = putBack;
  const comes = typed.comesBack === true;
  const bind = useKeptDraft(
    () => {
      const last = hold(one);
      return last && { key: one.of, name: one.name, base: one.base, ...last };
    },
    comes ? "never" : false,
  );

  // biome-ignore lint/correctness/useExhaustiveDependencies: said anew at each change, and for another account
  useEffect(() => {
    if (isWritten) {
      // Its words are of whoever works here now, whatever is known of them by then.
      void hold(one)?.words.turn;
      bind();
    } else if (one.wasTyped && one.held !== null) settleOne(one);
    one.wasTyped = isWritten;
  }, [one, isWritten, text, of, account, bind]);
  useEffect(() => (isWritten ? hasWords() : undefined), [isWritten]);

  const claimant = useRef({});
  useEffect(() => {
    if (comes) {
      one.held = comesBack(one.of);
    } else if (taker.current !== undefined && isKnown) {
      const kept = takeDraft(one.of, claimant.current);
      if (kept === null || isOvertaken(kept, one.base)) return;
      one.held = { words: kept.words, version: kept.version, text: kept.text };
      taker.current(kept.text);
    }
  }, [one, comes, isKnown]);

  useEffect(() => {
    if (isGivenUp !== null) isGivenUp.current = false;
    return () => {
      const last = hold(one) ?? one.held;
      if (last === null || isHeldInDrafts(last.words)) return;
      one.held = null;
      if (isGivenUp?.current === true) return settleDraft(last.words, last.version);
      if (comes && one.account !== undefined) return goesOn(one.of, last, one.account);
      one.gone = last;
      last.words.rescue(last.text, last.version, false, one.base);
    };
  }, [one, comes, isGivenUp]);

  const settle = useCallback(() => settleOne(one), [one]);
  return { field: KEPT, settle };
}

/** {@link useKeptField} for one of several texts of a form, where the field is somebody else's. */
export function KeepsText({ putBack, ...typed }: TypedText & { putBack?: (text: string) => void }) {
  useKeptField(typed, putBack);
  return null;
}
