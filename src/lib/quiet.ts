/**
 * Quiet: what moves or asks by itself stands still, because somebody needs the frames or is not to be disturbed. Whoever needs it
 * asks for it ({@link keepQuiet}), and it holds until all who asked have let it go.
 */
import { useRef, useSyncExternalStore } from "react";

const asked = new Set<symbol>();
const listeners = new Set<() => void>();
const tell = () => {
  for (const listener of [...listeners]) listener();
};

export const isQuiet = (): boolean => asked.size > 0;

/** Asks for quiet until the returned function is called. */
export function keepQuiet(): () => void {
  const one = Symbol();
  asked.add(one);
  if (asked.size === 1) tell();
  return () => {
    if (asked.delete(one) && asked.size === 0) tell();
  };
}

/** Hears when it begins and when it is over. */
export function onQuiet(listener: () => void): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

/** Does `run` now, or once as soon as quiet is over. Called before that, the answer takes it back. */
export function afterQuiet(run: () => void): () => void {
  if (!isQuiet()) {
    run();
    return () => {};
  }
  const off = onQuiet(() => {
    if (isQuiet()) return;
    off();
    run();
  });
  return off;
}

export const useQuiet = (): boolean => useSyncExternalStore(onQuiet, isQuiet);

/**
 * `value` as it was when quiet began, and as it is by now once that is over: for what would appear, change its words or move something
 * beside it. Whatever came in between is passed over; only the last of it shows.
 * Not for what somebody has to be told at once: a recording that failed, a full disk, a save that did not go through, or a change of
 * somebody else's to what they write on.
 */
export function useHeld<T>(value: T): T {
  const quiet = useQuiet();
  const shown = useRef(value);
  if (!quiet) shown.current = value;
  return shown.current;
}
