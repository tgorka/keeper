/** The link between this device and the server of each domain, as the shell tells it: one rule for the map, the shelf and the page. */
import { logFailure } from "@/lib/failure";
import {
  type HqStatusVm,
  hqDomainsSubscribe,
  hqDomainsUnsubscribe,
  hqStatusSubscribe,
  hqStatusUnsubscribe,
} from "@/lib/ipc/client";
import type { DomainsState } from "@/lib/ipc/gen/DomainsState";
import type { HqDatabaseState } from "@/lib/ipc/gen/HqDatabaseState";
import { hqHolderStore } from "@/lib/stores/hq-holder";

const logLink = logFailure("keeperbook.link");

/** A start and a change of network pass by without a word: only after this long is anybody told that they are offline. */
export const OFFLINE_AFTER_MS = 3_000;

type Databases = HqStatusVm["databases"];

/**
 * How a domain is linked with its server now. Only `false` is offline.
 *
 * - `true`: linked.
 * - `"reading"`: the server answers, and this device still takes in what it has: a big drive for the first time, or for good
 *   where a network lets no WebSocket through.
 * - `"apart"`: no server is asked, as none is set, or this device was removed or is not let in. That is told elsewhere.
 * - `false`: the server does not answer.
 * - `null`: nobody knows.
 */
export type Link = boolean | "reading" | "apart" | null;
export type Linked = (domain: string) => Link;
/** Follows the link: tells it at once and at every change, until the returned function is called. */
export type FollowLink = (told: (linked: Linked) => void) => () => void;

/** `connecting` stands for a first reading and for a start without a network: `away`, the server gave no answer at all, tells which. */
const isSilent = (state: HqDatabaseState, away: boolean): boolean =>
  state === "offline" || (state === "connecting" && away);

/** The domains whose server does not answer. */
export const silentOf = (databases: Databases, away: boolean): string[] =>
  databases.filter(({ state }) => isSilent(state, away)).map(({ name }) => name);

function linkOf(state: HqDatabaseState, server: DomainsState | null): Link {
  if (state === "connected") return true;
  if (isSilent(state, server === "offline")) return false;
  if (state !== "connecting") return "apart";
  return server === "current" ? "reading" : null;
}

function followStream(subscribe: () => Promise<string>, leave: (id: string) => Promise<void>) {
  let subscription: string | null = null;
  let over = false;
  const stop = (id: string) => void leave(id).catch(logLink);
  subscribe().then((id) => {
    if (over) stop(id);
    else subscription = id;
  }, logLink);
  return () => {
    over = true;
    if (subscription !== null) stop(subscription);
  };
}

/** What the shell says of the domains here, and of their server when it was last asked for them; `null` before it said so. */
export function followServer(
  told: (databases: Databases, server: DomainsState | null) => void,
): () => void {
  let databases: Databases | null = null;
  let server: DomainsState | null = null;
  let over = false;
  const tell = () => {
    if (!over && databases !== null) told(databases, server);
  };
  const stops = [
    followStream(
      () =>
        hqStatusSubscribe((status) => {
          if (status.holder !== undefined) {
            hqHolderStore.getState().setHolder(status.holder);
          }
          databases = status.databases;
          tell();
        }),
      hqStatusUnsubscribe,
    ),
    followStream(
      () =>
        hqDomainsSubscribe(({ state }) => {
          // It is told at every change of a domain's people as well.
          if (state === server) return;
          server = state;
          tell();
        }),
      hqDomainsUnsubscribe,
    ),
  ];
  return () => {
    over = true;
    for (const stop of stops) stop();
  };
}

export const followStatus: FollowLink = (told) =>
  followServer((databases, server) => {
    const links = new Map(databases.map(({ name, state }) => [name, linkOf(state, server)]));
    told((domain) => links.get(domain) ?? null);
  });
