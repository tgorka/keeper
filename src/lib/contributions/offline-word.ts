/** What the map of a phone or a tablet says while the servers of its drives do not answer. */
import { useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import {
  type HqStatusVm,
  hqDomainsSubscribe,
  hqDomainsUnsubscribe,
  hqStatusSubscribe,
  hqStatusUnsubscribe,
} from "@/lib/ipc/client";
import { OFFLINE_AFTER_MS } from "@/lib/keeperbook/session/link";

const logStatus = logFailure("journey.offline");

/**
 * The domains whose server does not answer. One that is `connecting` may be reading its first rows for minutes, so it
 * counts only while the server gave no answer at all (`away`), as after a start without a network. A device that was
 * removed, or has no server, is told elsewhere.
 */
export const silentOf = (databases: HqStatusVm["databases"], away: boolean): string[] =>
  databases
    .filter(({ state }) => state === "offline" || (state === "connecting" && away))
    .map(({ name }) => name);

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

/** Follows a stream of keeper's until the returned function is called. */
function follow(subscribe: () => Promise<string>, unsubscribe: (id: string) => Promise<void>) {
  let subscription: string | null = null;
  let over = false;
  const leave = (id: string) => void unsubscribe(id).catch(logStatus);
  subscribe().then((id) => {
    if (over) leave(id);
    else subscription = id;
  }, logStatus);
  return () => {
    over = true;
    if (subscription !== null) leave(subscription);
  };
}

/** {@link offlineWord}, once it was so for a while: a start and a change of network pass by without a word. */
export function useOfflineWord(
  drives: readonly string[],
  at: readonly string[],
): OfflineWord | null {
  const [silent, setSilent] = useState<readonly string[]>([]);
  useEffect(() => {
    let databases: HqStatusVm["databases"] = [];
    let away = false;
    let over = false;
    let wait: ReturnType<typeof setTimeout> | undefined;
    let last = "";
    const look = () => {
      const next = silentOf(databases, away);
      // The status is told at every edit: only another answer begins the wait anew.
      if (over || next.join() === last) return;
      last = next.join();
      clearTimeout(wait);
      // Back again is said at once.
      setSilent((was) => was.filter((one) => next.includes(one)));
      if (next.length > 0) wait = setTimeout(() => setSilent(next), OFFLINE_AFTER_MS);
    };
    const leaveStatus = follow(
      () =>
        hqStatusSubscribe((status) => {
          databases = status.databases;
          look();
        }),
      hqStatusUnsubscribe,
    );
    const leaveDomains = follow(
      () =>
        hqDomainsSubscribe(({ state }) => {
          away = state === "offline";
          look();
        }),
      hqDomainsUnsubscribe,
    );
    return () => {
      over = true;
      clearTimeout(wait);
      leaveStatus();
      leaveDomains();
    };
  }, []);
  return offlineWord(silent, drives, at);
}
