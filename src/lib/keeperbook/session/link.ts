/** The link between this device and the server of each domain, as the shell tells it. */
import { logFailure } from "@/lib/failure";
import { hqStatusSubscribe, hqStatusUnsubscribe } from "@/lib/ipc/client";

const logLink = logFailure("keeperbook.link");

/** A start and a change of network pass by without a word: only after this long is anybody told that they are offline. */
export const OFFLINE_AFTER_MS = 3_000;

/** Whether a domain is linked with its server now; `null` while nobody knows. */
export type Linked = (domain: string) => boolean | null;
/** Follows the link: tells it at once and at every change, until the returned function is called. */
export type FollowLink = (told: (linked: Linked) => void) => () => void;

export const followStatus: FollowLink = (told) => {
  let subscription: string | null = null;
  let over = false;
  const leave = (id: string) => void hqStatusUnsubscribe(id).catch(logLink);
  hqStatusSubscribe(({ databases }) => {
    if (over) return;
    const states = new Map(databases.map(({ name, state }) => [name, state === "connected"]));
    told((domain) => states.get(domain) ?? null);
  }).then((id) => {
    if (over) leave(id);
    else subscription = id;
  }, logLink);
  return () => {
    over = true;
    if (subscription !== null) leave(subscription);
  };
};
