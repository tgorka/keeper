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
 * the drive it belongs to ({@link purgeDrafts}).
 */
import { useLayoutEffect, useRef } from "react";
import { flushSync } from "react-dom";

/** Unsaved text and what it belongs to: a key no other thing a person edits has. */
export interface Unsaved {
  key: string;
  text: string;
  /** What the text was before the person changed it, for an editor that must see it moved. */
  base?: string;
  /** Whether it is this device's own, of no account and no drive. */
  device?: boolean;
}

const kept = new Map<string, Unsaved>();
let leaving = false;

/**
 * Runs `go`, which takes the person to another view, without losing what they were typing. `of` is what goes, where that is not
 * all of the page: the focus stays with whatever else has it.
 */
export function leaveKeepingDrafts(go: () => void, of: Element = document.documentElement): void {
  const { activeElement } = document;
  // Nothing blurs a field that is unmounted, so what saves on blur is told here.
  if (activeElement instanceof HTMLElement && of.contains(activeElement)) activeElement.blur();
  // Already inside an enclosing `leaveKeepingDrafts` flush (for instance when a link or
  // `window.show` calls `setView` and a standing room's `holdViewDoor` also wraps the switch):
  // run inline so we never nest `flushSync` or clear `leaving` before the outer flush completes.
  if (leaving) {
    go();
    return;
  }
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
  latest.current = unsaved;
  useLayoutEffect(
    () => () => {
      const left = always || leaving ? latest.current() : null;
      if (left !== null) kept.set(left.key, left);
    },
    [always],
  );
}

/** Keeps `unsaved` though its editor stays, because it shows something else from now on. */
export function keepDraft(unsaved: Unsaved): void {
  kept.set(unsaved.key, unsaved);
}

/**
 * What was kept for `key`, once: it is the editor's again. (A strict render runs an effect twice, so
 * it goes after the turn that asked.)
 */
export function takeDraft(key: string): Unsaved | null {
  queueMicrotask(() => kept.delete(key));
  return kept.get(key) ?? null;
}

/** `text` of `key` was saved after its editor went away: nothing is unsaved. */
export function dropDraft(key: string, text: string): void {
  if (kept.get(key)?.text === text) kept.delete(key);
}

/**
 * The device's account or its domains changed: what was kept of any is forgotten, also of those that
 * are still here. A drive that comes back under the same name may be another person's.
 */
export function purgeDrafts(): void {
  for (const { key, device } of kept.values()) if (device !== true) kept.delete(key);
}
