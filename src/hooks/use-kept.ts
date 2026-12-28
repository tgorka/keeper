/**
 * How something kept in Rust stands (`undefined` until that was read), and the way to change it: a change is shown at once, and
 * taken back where it was not kept. The newest press counts, so neither a slow read nor a slow write that failed can undo a newer
 * one.
 */
import { useEffect, useRef, useState } from "react";

export function useKept<T>(
  /** What it is of: another one is read anew. */
  subject: string,
  read: () => Promise<T>,
  write: (next: T) => Promise<void>,
): [T | undefined, (next: T, before: T) => void] {
  const [value, setValue] = useState<T | undefined>(undefined);
  const writeId = useRef(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: read once for each subject; the acts are made anew by every render.
  useEffect(() => {
    let cancelled = false;
    void read().then((now) => {
      if (!cancelled && writeId.current === 0) setValue(now);
    });
    return () => {
      cancelled = true;
    };
  }, [subject]);
  const change = (next: T, before: T) => {
    writeId.current += 1;
    const id = writeId.current;
    setValue(next);
    write(next).catch(() => {
      if (id === writeId.current) setValue(before);
    });
  };
  return [value, change];
}
