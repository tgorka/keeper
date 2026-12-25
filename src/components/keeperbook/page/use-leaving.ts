import { useCallback, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import type { PageSession } from "@/lib/keeperbook/types";
import type { Unkept } from "./leave-dialog";

/** How long a page waits for its last words to be kept before it asks the person. */
export const LEAVE_WAIT_MS = 3000;

export interface Leaving {
  /** Set while the person is asked. */
  readonly asked: { readonly why: Unkept; go(): void } | null;
  stay(): void;
  /** Work that has to end before the page goes: a picture that is being stored, a name on its way to the file. */
  busyWith<T>(work: Promise<T>): Promise<T>;
  /**
   * Goes when this device has everything, else asks. What the session said last may be older than the last words, so its state is
   * read after it has looked, and never the one on the screen. A second call while the first waits does nothing.
   */
  leave(go: () => void | Promise<void>): Promise<void>;
}

export function useLeaving(session: PageSession, endText: () => void): Leaving {
  const [asked, setAsked] = useState<Leaving["asked"]>(null);
  const waiting = useRef(false);
  const work = useRef(new Set<Promise<unknown>>());
  const latest = useRef(endText);
  latest.current = endText;

  const busyWith = useCallback(<T>(one: Promise<T>): Promise<T> => {
    const ended = one.then(
      () => undefined,
      () => undefined,
    );
    work.current.add(ended);
    void ended.then(() => work.current.delete(ended));
    return one;
  }, []);

  const unkept = useCallback(async (): Promise<Unkept | null> => {
    latest.current();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const patience = new Promise<"late">((resolve) => {
      timer = setTimeout(() => resolve("late"), LEAVE_WAIT_MS);
    });
    const kept = (async () => {
      // What it brings has to be on the page before the page is kept.
      while (work.current.size > 0) await Promise.all(work.current);
      await session.flush();
      return "kept" as const;
    })().catch((error: unknown) => {
      logFailure("keeperbook.leave")(error);
      return "failed" as const;
    });
    const answer = await Promise.race([kept, patience]);
    clearTimeout(timer);
    const { save, notice } = session.state;
    if (answer === "failed" || notice === "device_failed") return "failed";
    const unsure = work.current.size > 0 || save === "saving" || save === "unsaved";
    return answer === "late" && unsure ? "saving" : null;
  }, [session]);

  const leave = useCallback(
    async (go: () => void | Promise<void>) => {
      if (waiting.current) return;
      waiting.current = true;
      try {
        const why = await unkept();
        if (why === null) await go();
        else setAsked({ why, go: () => void go() });
      } finally {
        waiting.current = false;
      }
    },
    [unkept],
  );
  return { asked, stay: useCallback(() => setAsked(null), []), busyWith, leave };
}
