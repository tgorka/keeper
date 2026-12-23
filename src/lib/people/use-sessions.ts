/** When what the sessions list is read again (D-53): `sessions.ts` says what is read. */
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { useStore } from "zustand";
import { logCode } from "./people";
import { sessionLinksStore } from "./sessions";

/** What could not be read is asked for again after these: just after keeper starts, a drive is late. */
const AGAIN_MS = [3_000, 10_000, 30_000, 60_000];
/** The least between two readings of a person who comes and goes. */
const RETURN_MS = 10_000;

/** What was read last; `failed` when the reading after it found nothing at all to say. */
interface Reading<T> {
  found: T | null;
  failed: boolean;
}
const NOTHING = { found: null, failed: false } as const;

const isShown = () => document.visibilityState !== "hidden";
function followShown(changed: () => void): () => void {
  document.addEventListener("visibilitychange", changed);
  return () => document.removeEventListener("visibilitychange", changed);
}

/**
 * What `read` finds: when it is another function (keep it stable), when a list was changed here, when
 * the person comes back to keeper, and while a drive is `unread`. That last one waits while the window
 * is hidden, and is made up for when it shows again. `null` reads nothing and keeps what was found;
 * `keeps` false forgets it, and so does an account that signed out.
 */
export function useSessionsRead<T extends { unread: readonly string[] }>(
  read: (() => Promise<T>) | null,
  keeps = true,
): Reading<T> {
  const round = useStore(sessionLinksStore, (s) => s.round);
  const gone = useStore(sessionLinksStore, (s) => s.gone);
  const [state, setState] = useState<Reading<T>>(NOTHING);
  const [asked, ask] = useState(0);
  const [againAtMs, setAgainAtMs] = useState<number | null>(null);
  const shown = useSyncExternalStore(followShown, isShown);
  const failures = useRef(0);
  const readAtMs = useRef(0);

  useEffect(() => {
    if (keeps) return;
    failures.current = 0;
    setState(NOTHING);
  }, [keeps]);

  // An account signed out: nothing that may name its rooms is kept, whoever looks.
  const knew = useRef(gone);
  useLayoutEffect(() => {
    if (knew.current === gone) return;
    knew.current = gone;
    setState(NOTHING);
  }, [gone]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `round` and `asked` are asks to read again.
  useEffect(() => {
    setAgainAtMs(null);
    if (read === null) return;
    let live = true;
    const later = () => {
      setAgainAtMs(Date.now() + AGAIN_MS[Math.min(failures.current, AGAIN_MS.length - 1)]);
      failures.current += 1;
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
        logCode("sessions.read")(raw);
        setState(({ found }) => ({ found, failed: true }));
        later();
      },
    );
    return () => {
      live = false;
    };
  }, [read, round, asked]);

  useEffect(() => {
    if (againAtMs === null || !shown) return;
    const timer = setTimeout(() => ask((n) => n + 1), Math.max(0, againAtMs - Date.now()));
    return () => clearTimeout(timer);
  }, [againAtMs, shown]);

  useEffect(() => {
    const back = () => {
      if (Date.now() - readAtMs.current >= RETURN_MS) ask((n) => n + 1);
    };
    window.addEventListener("focus", back);
    return () => window.removeEventListener("focus", back);
  }, []);

  return state;
}
