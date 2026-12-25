import { useCallback, useEffect, useRef, useState } from "react";

/** The bars come back this long after the pen was last lifted. */
export const FOLD_REST_MS = 650;

export interface Fold {
  /** The bars are out of the way. */
  readonly folded: boolean;
  /** The pen is down. */
  readonly writing: boolean;
  onWriting(writing: boolean): void;
  /** Brings the bars back at once; not under a pen that is writing. */
  reveal(): void;
}

export function useFold(enabled: boolean): Fold {
  const [folded, setFolded] = useState(false);
  const [writing, setWriting] = useState(false);
  const down = useRef(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  const onWriting = useCallback(
    (now: boolean) => {
      down.current = now;
      setWriting(now);
      clearTimeout(timer.current);
      if (now) setFolded(enabled);
      else timer.current = setTimeout(() => setFolded(false), FOLD_REST_MS);
    },
    [enabled],
  );
  const reveal = useCallback(() => {
    if (down.current) return;
    clearTimeout(timer.current);
    setFolded(false);
  }, []);
  return { folded: folded && enabled, writing, onWriting, reveal };
}
