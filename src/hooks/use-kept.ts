/**
 * How something kept in Rust stands, and the way to change it: `undefined` until that was read, {@link NOT_READ} where it could not be.
 * A change is shown at once; one that was not kept is read again (`keeping.ts`). For another account it is another component, by its key.
 */
import { useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import { keeping } from "@/lib/keeping";

/** Nobody knows how it stands. The word the person reads too, and none of the values. */
export const NOT_READ = "not read";

export function useKept<T extends boolean | null>(
  /** Where the log says that it failed. */
  source: string,
  /** Rejects where it cannot be read. */
  get: () => Promise<T>,
  set: (next: T) => Promise<void>,
): [T | typeof NOT_READ | undefined, (next: T) => void] {
  const [value, setValue] = useState<T | typeof NOT_READ | undefined>(undefined);
  const [kept] = useState(() =>
    keeping<T>({
      get,
      set,
      show: setValue,
      unread: (raw) => {
        logFailure(source)(raw);
        setValue(NOT_READ);
      },
    }),
  );
  useEffect(() => void kept.read(), [kept]);
  const change = (next: T) => {
    setValue(next);
    void kept.write(next).catch(logFailure(source));
  };
  return [value, change];
}
