/**
 * One act at a time at a panel's saved states (D-125): what a row does, `Undo` and a restore go through one gate
 * of the bar, or of the dialog of every panel. Each of them ends with a sentence in the same place; two at once
 * would take the other's `Undo` away before anybody could press it.
 */
import { useMemo, useRef, useState } from "react";

/** Another act runs, and this one was not begun. */
export const HELD = Symbol("held");

export interface Gate {
  readonly busy: boolean;
  /** Runs it alone. Asked as it is called, whatever drawing the caller is of. */
  readonly alone: <T>(run: () => Promise<T>) => Promise<T | typeof HELD>;
}

export function useGate(): Gate {
  const [busy, setBusy] = useState(false);
  const held = useRef(false);
  return useMemo(
    () => ({
      busy,
      async alone(run) {
        if (held.current) return HELD;
        held.current = true;
        setBusy(true);
        try {
          return await run();
        } finally {
          held.current = false;
          setBusy(false);
        }
      },
    }),
    [busy],
  );
}

/** For a button that rests while an act runs and keeps the focus: `disabled` would give it to the page. */
export const resting = (rests: boolean) =>
  rests ? { "aria-disabled": true, className: "aria-disabled:opacity-50" } : {};
