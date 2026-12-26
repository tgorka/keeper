/**
 * Unsaved text that outlives its editor (companion E04, D-51).
 *
 * A `keeper://` link another program opens moves the main window to another view, and no person
 * pressed anything: the editor on the view before goes away with whatever was typed in it. That
 * opening is harmless only if the text is not lost, so {@link leaveKeepingDrafts} has every editor
 * that saves on blur save, and one that uses {@link useKeptDraft} hands its unsaved text over as it
 * unmounts. The same editor takes it back with {@link takeDraft} when the person returns.
 *
 * In memory only, and never a second copy of what is on disk: an editor that is left any other way
 * keeps nothing here, unless it asks to (`always`). What is kept must never be worse than its loss,
 * so an editor answers nothing while it loads, saves or sends, and nothing outlives the account or
 * the drive it belongs to ({@link purgeDrafts}), nor the turn it was typed in ({@link turnIsOver}).
 */
import { useLayoutEffect, useRef } from "react";
import { flushSync } from "react-dom";
import { keptDraftsChanged } from "./close-edits";
import { HeldWords, turnNow } from "./kept-texts";

/** Unsaved text and what it belongs to: a key no other thing a person edits has. */
export interface Unsaved {
  key: string;
  kind?: "session" | "note" | "node" | "file";
  text: string;
  /** What the text was before the person changed it, for an editor that must see it moved. */
  base?: string;
  /** Whether it is this device's own, of no account and no drive. */
  device?: boolean;
}

const kept = new Map<string, Unsaved & { words: HeldWords }>();
/** What this device kept as its author's when their turn was over, by key: it may be saved yet. */
const rescued = new Map<string, { text: string; words: HeldWords }>();
let leaving = false;

/** Runs `go`, which takes the person to another view, without losing what they were typing. */
export function leaveKeepingDrafts(go: () => void): void {
  // Nothing blurs a field that is unmounted, so what saves on blur is told here.
  if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
  leaving = true;
  try {
    // The editors unmount before this returns, and not in some later render.
    flushSync(go);
  } finally {
    leaving = false;
  }
}

/**
 * Keeps what `unsaved` answers when the editor goes away: while the person is taken elsewhere, or
 * with `always` however it goes.
 */
export function useKeptDraft(unsaved: () => Unsaved | null, always = false): void {
  const latest = useRef(unsaved);
  // Of whoever works here as this editor begins, however late it speaks.
  const words = useRef<HeldWords>(null);
  words.current ??= wordsFromHere();
  latest.current = unsaved;
  useLayoutEffect(
    () => () => {
      const left = always || leaving ? latest.current() : null;
      if (left !== null) keepDraft(left, words.current ?? undefined);
    },
    [always],
  );
}

const wordsFromHere = () => new HeldWords("recording", "note", () => "Recording note");

/** Keeps `unsaved` though its editor stays, because it shows something else from now on. */
export function keepDraft(unsaved: Unsaved, words = wordsFromHere()): void {
  // An editor of a turn that is over speaks last: these are not the next person's to see.
  if (words.turn !== turnNow()) {
    rescue({ ...unsaved, words });
    return;
  }
  kept.set(unsaved.key, { ...unsaved, words });
  keptDraftsChanged(kept.values());
}

/** What is this device's own is kept on its disk for its author, and what is of a drive or an account goes. */
function rescue({ key, text, device, words }: Unsaved & { words: HeldWords }) {
  if (device !== true) return;
  rescued.set(key, { text, words });
  words.rescue(text, 1, false);
}

/** Somebody else may work here from now on: nothing that was kept is shown to them. */
export function turnIsOver(): void {
  for (const draft of kept.values()) rescue(draft);
  kept.clear();
  keptDraftsChanged(kept.values());
}

/**
 * What was kept for `key`, once: it is the editor's again. (A strict render runs an effect twice, so
 * it goes after the turn that asked.)
 */
export function takeDraft(key: string): Unsaved | null {
  const draft = kept.get(key);
  if (!draft) return null;
  queueMicrotask(() => {
    if (kept.get(key) === draft && kept.delete(key)) keptDraftsChanged(kept.values());
  });
  return draft;
}

/** `text` of `key` was saved after its editor went away: nothing is unsaved. */
export function dropDraft(key: string, text: string): void {
  if (kept.get(key)?.text === text && kept.delete(key)) keptDraftsChanged(kept.values());
  const late = rescued.get(key);
  if (late?.text === text && rescued.delete(key)) late.words.saved(1);
}

/**
 * The device's account or its domains changed: what was kept of any is forgotten, also of those that
 * are still here. A drive that comes back under the same name may be another person's.
 */
export function purgeDrafts(): void {
  for (const { key, device } of kept.values()) if (device !== true) kept.delete(key);
  keptDraftsChanged(kept.values());
}
