/** What the map of a phone or a tablet says while the servers of its drives do not answer. */
import { useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import { type HqStatusVm, hqStatusSubscribe, hqStatusUnsubscribe } from "@/lib/ipc/client";
import { OFFLINE_AFTER_MS } from "@/lib/keeperbook/session/link";

const logStatus = logFailure("journey.offline");

/** The drives' domains whose server does not answer; a device that was removed, or has no server, is told elsewhere. */
export const silentOf = ({ databases }: Pick<HqStatusVm, "databases">): string[] =>
  databases
    .filter(({ state }) => state === "offline" || state === "connecting")
    .map(({ name }) => name);

/**
 * One word for whoever stands on a folder of the drives `at`, or on all drives together when it is none: that nothing
 * answers, or that what they look at does not. `null` while all is well there.
 */
export function offlineWord(
  silent: readonly string[],
  all: readonly string[],
  at: readonly string[],
): string | null {
  if (silent.length === 0) return null;
  if (all.every((one) => silent.includes(one))) return "Offline";
  const here = (at.length === 0 ? all : at).filter((one) => silent.includes(one));
  if (here.length === 0) return null;
  return here.length === 1 ? `${here[0]} is offline` : `${here.length} drives are offline`;
}

/** {@link offlineWord}, once it was so for a while: a start and a change of network pass by without a word. */
export function useOfflineWord(at: readonly string[]): string | null {
  const [told, setTold] = useState<{ silent: string[]; all: string[] }>({ silent: [], all: [] });
  useEffect(() => {
    let subscription: string | null = null;
    let over = false;
    let wait: ReturnType<typeof setTimeout> | undefined;
    let last = "";
    const leave = (id: string) => void hqStatusUnsubscribe(id).catch(logStatus);
    hqStatusSubscribe((status) => {
      const next = { silent: silentOf(status), all: status.databases.map(({ name }) => name) };
      const key = JSON.stringify(next);
      // The status is told at every edit: only another answer begins the wait anew.
      if (over || key === last) return;
      last = key;
      clearTimeout(wait);
      // Back again is said at once.
      setTold((was) => ({
        ...next,
        silent: was.silent.filter((one) => next.silent.includes(one)),
      }));
      if (next.silent.length > 0) wait = setTimeout(() => setTold(next), OFFLINE_AFTER_MS);
    }).then((id) => {
      if (over) leave(id);
      else subscription = id;
    }, logStatus);
    return () => {
      over = true;
      clearTimeout(wait);
      if (subscription !== null) leave(subscription);
    };
  }, []);
  return offlineWord(told.silent, told.all, at);
}
