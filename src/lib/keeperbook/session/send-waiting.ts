/**
 * Sends the work whose page is not open any more (INV-1): what was drawn without a connection, or left by an earlier
 * start. One page after another is opened, joined live and closed again as soon as its work is with the others, so it takes
 * one live place at most, and only while it needs it. A page somebody has open here is its own session's and is left alone.
 *
 * It goes at once when the link to the server is back and when keeper comes to the front, else on a quiet round. While
 * nothing waits there is no round, nobody follows the link, and nothing is read.
 */
import type { CoreClient } from "@/lib/core";
import { onDomainsMoved } from "@/lib/domains-moved";
import { logFailure } from "@/lib/failure";
import { hqStatusSubscribe, hqStatusUnsubscribe } from "@/lib/ipc/client";
import {
  type JournalHead,
  type JournalLocks,
  type JournalStore,
  journalLocks,
  journalStore,
} from "./journal-store";
import { isPageOpen, onPagesChanged, openPageSession, pagesChanged } from "./open-page";
import { type CacheReads, type DomainTarget, pageFiles } from "./page-files";
import { type OpenedPage, orNull, type PageSessionOptions } from "./page-session";
import { pagePictures } from "./pictures";
import { type Owner, onPrincipal, ownerNow } from "./principal";

/** How often it is tried again while something waits. */
export const ROUND_MS = 30_000;
/** What did not go though the link is there is tried ever more seldom, down to this. */
const SELDOM_MS = 10 * 60_000;
/** How long one page is given to reach its drive before the next is tried. */
const SEND_MS = 30_000;
/** The pause after each page: the core has other things to do. */
const PAUSE_MS = 250;

const logSending = logFailure("keeperbook.send");

/** Whether a domain is linked with its server now; `null` while nobody knows. */
export type Linked = (domain: string) => boolean | null;
/** Follows the link: tells it at once and at every change, until the returned function is called. */
export type FollowLink = (told: (linked: Linked) => void) => () => void;

export const followStatus: FollowLink = (told) => {
  let subscription: string | null = null;
  let over = false;
  const leave = (id: string) => void hqStatusUnsubscribe(id).catch(logSending);
  hqStatusSubscribe(({ databases }) => {
    if (over) return;
    const states = new Map(databases.map(({ name, state }) => [name, state === "connected"]));
    told((domain) => states.get(domain) ?? null);
  }).then((id) => {
    if (over) leave(id);
    else subscription = id;
  }, logSending);
  return () => {
    over = true;
    if (subscription !== null) leave(subscription);
  };
};

export interface SenderOptions extends Pick<PageSessionOptions, "createModel" | "store" | "locks"> {
  readonly reads?: CacheReads;
  /** The account at work, `null` for nobody. */
  readonly principal?: () => string | null;
  readonly follow?: FollowLink;
}

export interface Sender {
  /** Tries everything that waits now. */
  now(): void;
  stop(): void;
}

/** One page of which something waits: work in a journal, or pictures alone. */
interface Waiting extends DomainTarget {
  readonly owner: string;
  readonly entryId: string;
  readonly heads: readonly JournalHead[];
}

const parentOf = (path: string): string => path.slice(0, Math.max(0, path.lastIndexOf("/")));

export function createSender(client: CoreClient, options: SenderOptions = {}): Sender {
  const store: JournalStore = options.store ?? journalStore();
  const locks: JournalLocks = options.locks ?? journalLocks();
  const follow = options.follow ?? followStatus;

  let stopped = false;
  let linked: Linked = () => null;
  let unfollow: (() => void) | null = null;
  /** The domains something waits for. */
  let domains: readonly string[] = [];
  let timer: ReturnType<typeof setTimeout> | null = null;
  let running = false;
  /** Asked for while a round goes on: `true` for everything, whatever was tried before. */
  let again: boolean | null = null;
  /** By owner, what did not go: how often in a row, and when it is tried next. */
  const tries = new Map<string, { readonly times: number; readonly next: number }>();

  /** What waits for this person, but for the pages open here. */
  async function waiting({ principal }: Owner): Promise<Waiting[]> {
    if (principal === null) return [];
    const [heads, pictures] = await Promise.all([
      store.heads(principal),
      store.pictureOwners(principal),
    ]);
    const found = new Map<string, Waiting & { heads: JournalHead[] }>();
    for (const head of heads) {
      const { owner, server, domain, entryId } = head;
      const known = found.get(owner);
      if (known === undefined) found.set(owner, { owner, server, domain, entryId, heads: [head] });
      else known.heads.push(head);
    }
    for (const owner of pictures) {
      const [server, domain, entryId] = owner.slice(principal.length + 1).split("\n");
      if (entryId === undefined || found.has(owner)) continue;
      found.set(owner, { owner, server, domain, entryId, heads: [] });
    }
    return [...found.values()].filter((one) => !isPageOpen(one, one.entryId, principal));
  }

  /** Settles once the work is with the others, or cannot get there now. */
  const settled = (session: OpenedPage): Promise<void> =>
    new Promise((resolve) => {
      const stop = () => {
        clearTimeout(limit);
        unsubscribe();
        resolve();
      };
      const limit = setTimeout(stop, SEND_MS);
      const look = () => {
        const { save, writable } = session.state;
        // Nothing sends what was deleted, or may not be written any more.
        if (!writable || ["saved", "failed", "read_only", "offline"].includes(save)) stop();
      };
      const unsubscribe = session.subscribe(look);
      look();
    });

  async function sendWork(one: Waiting, own: Owner): Promise<void> {
    // A window that lives sends its own.
    const free = await Promise.all(one.heads.map(({ writer }) => locks.take(writer)));
    for (const release of free) release?.();
    if (free.every((release) => release === null)) return;
    const { server, domain, entryId, heads } = one;
    const session = await openPageSession({
      client,
      target: { server, domain },
      entryId,
      title: heads[0].title,
      store,
      locks,
      principal: own.principal,
      still: own.still,
      reads: options.reads,
      createModel: options.createModel,
      passing: true,
    }).catch(orNull(logSending));
    if (session === null) return;
    await settled(session);
    await session.close();
  }

  /** Pictures alone need no page opened, and no live place. */
  async function sendPictures(one: Waiting, own: Owner): Promise<void> {
    const { server, domain, entryId, owner } = one;
    const target = { server, domain };
    const files = pageFiles(client, target, options.reads, own.still);
    const pictures = pagePictures({
      target,
      files,
      store,
      owners: () => [owner],
      folder: async () => {
        const { drive, path } = await files.stat(entryId);
        return { drive, path: parentOf(path) };
      },
    });
    if (await pictures.send()) pagesChanged();
  }

  async function round(everything: boolean): Promise<void> {
    if (everything) tries.clear();
    const own = ownerNow(options.principal);
    const tried: string[] = [];
    for (const one of attend(await waiting(own))) {
      if (stopped || !own.still()) break;
      const { principal } = own;
      if (linked(one.domain) === false || isPageOpen(one, one.entryId, principal)) continue;
      if ((tries.get(one.owner)?.next ?? 0) > performance.now()) continue;
      tried.push(one.owner);
      if (one.heads.length > 0) await sendWork(one, own);
      // The page's session has sent them too, if it could.
      const left = principal === null ? [] : await store.pictureOwners(principal);
      if (left.includes(one.owner)) await sendPictures(one, own);
      await new Promise((resolve) => setTimeout(resolve, PAUSE_MS));
    }
    const left = new Map(attend(await waiting(own)).map((one) => [one.owner, one]));
    for (const owner of tried) {
      const one = left.get(owner);
      const times = (tries.get(owner)?.times ?? 0) + 1;
      // Without a link it was nobody's fault, and its return is told.
      if (one === undefined || linked(one.domain) === false) tries.delete(owner);
      else {
        const wait = Math.min(SELDOM_MS, ROUND_MS * 2 ** times);
        tries.set(owner, { times, next: performance.now() + wait });
      }
    }
  }

  /** Follows the link and comes back later for as long as anything waits, and not a moment longer. */
  function attend(all: Waiting[]): Waiting[] {
    if (timer !== null) clearTimeout(timer);
    timer = null;
    if (all.length === 0 || stopped) {
      unfollow?.();
      unfollow = null;
      linked = () => null;
      return all;
    }
    timer = setTimeout(() => run(false), ROUND_MS);
    domains = [...new Set(all.map(({ domain }) => domain))];
    unfollow ??= follow((next) => {
      const was = linked;
      linked = next;
      const back = domains.filter((domain) => was(domain) !== true && next(domain) === true);
      if (back.length > 0) run(back.some((domain) => was(domain) === false));
    });
    return all;
  }

  function run(everything: boolean): void {
    if (stopped) return;
    if (running) {
      again = again === true || everything;
      return;
    }
    running = true;
    void round(everything)
      .catch((error: unknown) => {
        logSending(error);
        // What could not be read is not "nothing".
        if (!stopped) timer ??= setTimeout(() => run(false), ROUND_MS);
      })
      .finally(() => {
        running = false;
        const next = again;
        again = null;
        if (next !== null) run(next);
      });
  }

  /** A page was closed or changed: whether something waits now. It is not sent right away, its link may be gone. */
  let looking = false;
  function look(): void {
    if (stopped || running || looking) return;
    looking = true;
    void waiting(ownerNow(options.principal))
      .then((all) => {
        // A round began meanwhile, and knows more.
        if (!running && (timer === null || all.length === 0)) attend(all);
      })
      .catch(logSending)
      .finally(() => {
        looking = false;
      });
  }

  const everything = () => run(true);
  const onVisible = () => {
    if (document.visibilityState !== "hidden") everything();
  };
  const stops = [
    onPagesChanged(look),
    // A device binds its domains a while after it starts, or when it is paired.
    onDomainsMoved(everything),
    // What another account left here goes when it is back.
    onPrincipal(everything),
  ];
  document.addEventListener("visibilitychange", onVisible);
  window.addEventListener("online", everything);
  everything();
  return {
    now: everything,
    stop() {
      stopped = true;
      attend([]);
      for (const stop of stops) stop();
      document.removeEventListener("visibilitychange", onVisible);
      window.removeEventListener("online", everything);
    },
  };
}
