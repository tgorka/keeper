import { useCallback, useEffect, useRef, useState } from "react";
import { workBegan, workLost } from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import type { PageSaveState, PageSession } from "@/lib/keeperbook/types";
import type { Unkept } from "./leave-dialog";

/** How long a page waits for its last words to be kept before it asks the person. */
export const LEAVE_WAIT_MS = 3000;
/** After this a state that says "this device has it" is no older than the last words, and the network is not waited for. */
const STATE_AFTER_MS = 500;
const HERE: ReadonlySet<PageSaveState> = new Set(["saved", "offline", "read_only"]);

export interface Leaving {
  /** Set while the person is asked. */
  readonly asked: Asked | null;
  stay(): void;
  /** The person leaves all the same: the question goes, and what was to happen is the answer. */
  goAnyway(): (() => void | Promise<void>) | null;
  /**
   * Work that has to end before the page goes: a picture that is being stored, a name on its way to the file. `came` tells from its
   * answer whether it came to something; what fails did not.
   */
  busyWith<T>(work: Promise<T>, came: (answer: T) => boolean): Promise<T>;
  /** Whether any of that work is under way. */
  isBusy(): boolean;
  /** Ends the text at once and waits for that work, not for ever; whether it ended, and all of it came to something. Asks nobody. */
  putDown(): Promise<boolean>;
  /**
   * Goes when this device has everything, else asks. What the session said last may be older than the last words, so its state is
   * read after it has looked, and never the one on the screen. A second call while the first waits does nothing.
   */
  leave(go: () => void | Promise<void>): Promise<void>;
  /** The same for a frame that does the going: whether the page may go. Asked again meanwhile it is the same answer. */
  canLeave(): Promise<boolean>;
}

interface Asked {
  readonly why: Unkept;
  go(): void | Promise<void>;
  /** Somebody waits for the answer that it stays. */
  stay?(): void;
}

export function useLeaving(session: PageSession, endText: () => void): Leaving {
  const [asked, setAsked] = useState<Asked | null>(null);
  const question = useRef<Asked | null>(null);
  /** One question at a time: a newer one is the answer "stay" to the one before. */
  const ask = useCallback((next: Asked | null) => {
    const before = question.current;
    question.current = next;
    setAsked(next);
    return before;
  }, []);
  const waiting = useRef(false);
  const work = useRef(new Set<Promise<void>>());
  /** How much was begun so far, and how much of it came to nothing. */
  const counts = useRef({ begun: 0, lost: 0 });
  const here = useRef(false);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
      question.current?.stay?.();
      question.current = null;
    };
  }, []);
  const latest = useRef(endText);
  latest.current = endText;

  const busyWith = useCallback(<T>(one: Promise<T>, came: (answer: T) => boolean): Promise<T> => {
    const lost = () => {
      counts.current.lost += 1;
      workLost();
    };
    const ended = one.then((answer) => {
      if (!came(answer)) lost();
    }, lost);
    work.current.add(ended);
    counts.current.begun += 1;
    workBegan();
    void ended.then(() => work.current.delete(ended));
    return one;
  }, []);

  /** What the work brings has to be on the page before the page is kept. */
  const workEnds = useCallback(async () => {
    while (work.current.size > 0) await Promise.all(work.current);
  }, []);
  const putDown = useCallback(async () => {
    const { lost } = counts.current;
    latest.current();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const patience = new Promise<void>((resolve) => {
      timer = setTimeout(resolve, LEAVE_WAIT_MS);
    });
    await Promise.race([workEnds(), patience]);
    clearTimeout(timer);
    return work.current.size === 0 && counts.current.lost === lost;
  }, [workEnds]);

  const unkept = useCallback(async (): Promise<Unkept | null> => {
    const { lost } = counts.current;
    latest.current();
    const timers: ReturnType<typeof setTimeout>[] = [];
    const told = () => {
      const { save, notice } = session.state;
      return notice !== "device_failed" && work.current.size === 0 && HERE.has(save);
    };
    const patience = new Promise<"late">((resolve) => {
      timers.push(setTimeout(() => told() && resolve("late"), STATE_AFTER_MS));
      timers.push(setTimeout(() => resolve("late"), LEAVE_WAIT_MS));
    });
    const kept = (async () => {
      let seen: number;
      do {
        seen = counts.current.begun;
        await workEnds();
        await session.flush();
        // Something may have been begun while the disk was asked.
      } while (counts.current.begun !== seen);
      return "kept" as const;
    })().catch((error: unknown) => {
      logFailure("keeperbook.leave")(error);
      return "failed" as const;
    });
    const answer = await Promise.race([kept, patience]);
    for (const timer of timers) clearTimeout(timer);
    const { save, notice } = session.state;
    if (answer === "failed" || notice === "device_failed") return "failed";
    if (work.current.size > 0) return "saving";
    if (answer === "late" && (save === "saving" || save === "unsaved")) return "saving";
    return counts.current.lost === lost ? null : "lost";
  }, [session, workEnds]);

  const leave = useCallback(
    async (go: () => void | Promise<void>) => {
      if (waiting.current) return;
      waiting.current = true;
      const why = await unkept();
      waiting.current = false;
      // Left another way meanwhile: what would go now is no longer this page.
      if (!here.current) return;
      if (why === null) await go();
      else ask({ why, go })?.stay?.();
    },
    [unkept, ask],
  );
  const answer = useRef<Promise<boolean> | null>(null);
  const canLeave = useCallback((): Promise<boolean> => {
    answer.current ??= (async () => {
      try {
        const why = await unkept();
        if (why === null || !here.current) return true;
        return await new Promise<boolean>((resolve) => {
          ask({ why, go: () => resolve(true), stay: () => resolve(false) })?.stay?.();
        });
      } finally {
        answer.current = null;
      }
    })();
    return answer.current;
  }, [unkept, ask]);
  const stay = useCallback(() => ask(null)?.stay?.(), [ask]);
  const goAnyway = useCallback(() => ask(null)?.go ?? null, [ask]);
  const isBusy = useCallback(() => work.current.size > 0, []);
  return { asked, stay, goAnyway, busyWith, isBusy, putDown, leave, canLeave };
}
