/** What the map of a phone or a tablet says while the servers of its drives do not answer. */
import { useEffect, useState } from "react";
import { followServer, OFFLINE_AFTER_MS, silentOf } from "@/lib/keeperbook/session/link";

/** The word: with the `name` of the one drive it is of, which gives way first where there is no room. */
export interface OfflineWord {
  readonly name: string | null;
  readonly says: string;
}

/**
 * One word for whoever stands on a folder of the drives `at`, or on all of the map's (`drives`) when it is none: that
 * nothing answers, or that what they look at does not. `null` while all is well there.
 */
export function offlineWord(
  silent: readonly string[],
  drives: readonly string[],
  at: readonly string[],
): OfflineWord | null {
  const quiet = drives.filter((one) => silent.includes(one));
  if (quiet.length === 0) return null;
  if (quiet.length === drives.length) return { name: null, says: "Offline" };
  const here = at.length === 0 ? quiet : quiet.filter((one) => at.includes(one));
  if (here.length === 0) return null;
  return here.length === 1
    ? { name: here[0], says: "is offline" }
    : { name: null, says: `${here.length} drives are offline` };
}

/** {@link offlineWord}, once it was so for a while: a start and a change of network pass by without a word. */
export function useOfflineWord(
  drives: readonly string[],
  at: readonly string[],
): OfflineWord | null {
  const [silent, setSilent] = useState<readonly string[]>([]);
  useEffect(() => {
    let wait: ReturnType<typeof setTimeout> | undefined;
    let last = "";
    const stop = followServer((databases, server) => {
      const next = silentOf(databases, server === "offline");
      // The status is told at every edit: only another answer begins the wait anew.
      if (next.join() === last) return;
      last = next.join();
      clearTimeout(wait);
      // Back again is said at once.
      setSilent((was) => was.filter((one) => next.includes(one)));
      if (next.length > 0) wait = setTimeout(() => setSilent(next), OFFLINE_AFTER_MS);
    });
    return () => {
      clearTimeout(wait);
      stop();
    };
  }, []);
  return offlineWord(silent, drives, at);
}
