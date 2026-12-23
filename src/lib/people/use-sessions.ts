/** When what the sessions list is read again (D-52): `sessions.ts` says what is read. */
import { useEffect, useRef, useState } from "react";
import { useStore } from "zustand";
import { logFailure } from "@/lib/failure";
import { sessionLinksStore } from "./sessions";

/** What could not be read is asked for again after these: just after keeper starts, a drive is late. */
const AGAIN_MS = [3_000, 10_000, 30_000, 60_000];
/** The least between two readings of a person who comes and goes. */
const RETURN_MS = 10_000;

/**
 * What `read` finds: when it is another function (keep it stable), when a list was changed here, when
 * the person comes back to keeper, and while a drive is `unread`. `null` reads nothing and keeps what
 * was found. `failed` is a reading that found nothing at all to say.
 */
export function useSessionsRead<T extends { unread: readonly string[] }>(
  read: (() => Promise<T>) | null,
): { found: T | null; failed: boolean } {
  const round = useStore(sessionLinksStore, (s) => s.round);
  const [state, setState] = useState<{ found: T | null; failed: boolean }>({
    found: null,
    failed: false,
  });
  const [asked, ask] = useState(0);
  const failures = useRef(0);
  const readAtMs = useRef(0);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `round` and `asked` are asks to read again.
  useEffect(() => {
    if (read === null) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const later = () => {
      const wait = AGAIN_MS[Math.min(failures.current, AGAIN_MS.length - 1)];
      failures.current += 1;
      timer = setTimeout(() => ask((n) => n + 1), wait);
    };
    readAtMs.current = Date.now();
    read().then(
      (next) => {
        if (!live) return;
        setState((now) =>
          !now.failed && JSON.stringify(now.found) === JSON.stringify(next)
            ? now
            : { found: next, failed: false },
        );
        if (next.unread.length > 0) later();
        else failures.current = 0;
      },
      (raw: unknown) => {
        if (!live) return;
        logFailure("sessions.read")(raw);
        setState(({ found }) => ({ found, failed: true }));
        later();
      },
    );
    return () => {
      live = false;
      if (timer !== null) clearTimeout(timer);
    };
  }, [read, round, asked]);

  useEffect(() => {
    const back = () => {
      if (Date.now() - readAtMs.current >= RETURN_MS) ask((n) => n + 1);
    };
    window.addEventListener("focus", back);
    return () => window.removeEventListener("focus", back);
  }, []);

  return state;
}
