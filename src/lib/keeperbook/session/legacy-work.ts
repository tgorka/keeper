/**
 * Explicit user-confirmed recovery for pre-upgrade Keeperbook journals and pictures (KB/AD-11).
 *
 * Earlier versions of keeper wrote IndexedDB records under `"device"` or `"account:<id>:<login>"`
 * without the paired HQ actor. Because those keys cannot prove which HQ actor wrote them, they
 * stay preserved untouched on disk, are never read by pages or sent automatically, and are only
 * re-keyed into the current principal — or discarded — on the person's explicit action.
 */
import type { LegacyWork } from "../shelf";
import {
  type JournalHead,
  type JournalLocks,
  type JournalStore,
  LEGACY_HEADS_CHANGED,
  ownerOf,
} from "./journal-store";
import { pagesChanged } from "./open-page";
import {
  isLegacyPrincipal,
  legacyPrincipalAllowed,
  ownerNow,
  parseOwner,
  principalNow,
  serverMatchesPrincipal,
} from "./principal";

export type { LegacyWork };

const adoptedListeners = new Set<() => void>();

/** Told when the person explicitly brings a preserved pre-upgrade page into their current account. */
export function onLegacyAdopted(listener: () => void): () => void {
  adoptedListeners.add(listener);
  return () => adoptedListeners.delete(listener);
}

function tellAdopted(): void {
  for (const listener of [...adoptedListeners]) listener();
}

function eligible(
  legacyPrincipal: string,
  server: string,
  currentPrincipal: string | null,
): boolean {
  return (
    isLegacyPrincipal(legacyPrincipal) &&
    legacyPrincipalAllowed(legacyPrincipal, currentPrincipal) &&
    serverMatchesPrincipal(server, currentPrincipal)
  );
}

/**
 * Lists preserved pre-upgrade journals and unsent pictures eligible for `principal`.
 * Returns `[]` when nobody is signed in/paired. Never modifies or adopts any record.
 */
export async function listLegacyWork(
  store: JournalStore,
  principal: string | null = principalNow(),
): Promise<readonly LegacyWork[]> {
  if (principal === null) return [];
  const [heads, pictureOwners] = await Promise.all([store.allHeads(), store.allPictureOwners()]);
  const grouped = new Map<
    string,
    {
      readonly legacyPrincipal: string;
      readonly server: string;
      readonly domain: string;
      readonly entryId: string;
      title: string;
      changedMs: number;
    }
  >();
  for (const head of heads) {
    if (!eligible(head.principal, head.server, principal)) continue;
    const existing = grouped.get(head.owner);
    if (existing === undefined) {
      grouped.set(head.owner, {
        legacyPrincipal: head.principal,
        server: head.server,
        domain: head.domain,
        entryId: head.entryId,
        title: head.title,
        changedMs: head.changedMs,
      });
    } else {
      if (head.changedMs >= existing.changedMs) {
        existing.changedMs = head.changedMs;
        if (head.title) existing.title = head.title;
      } else if (!existing.title && head.title) {
        existing.title = head.title;
      }
    }
  }
  for (const owner of pictureOwners) {
    if (grouped.has(owner)) continue;
    const parsed = parseOwner(owner);
    if (parsed === null || !eligible(parsed.principal, parsed.server, principal)) continue;
    grouped.set(owner, {
      legacyPrincipal: parsed.principal,
      server: parsed.server,
      domain: parsed.domain,
      entryId: parsed.entryId,
      title: "",
      changedMs: 0,
    });
  }
  if (grouped.size === 0) return [];
  const entries = await Promise.all(
    [...grouped.entries()].map(async ([owner, info]): Promise<LegacyWork> => {
      const pics = await store.pictures(owner);
      return {
        owner,
        legacyPrincipal: info.legacyPrincipal,
        server: info.server,
        domain: info.domain,
        entryId: info.entryId,
        title: info.title,
        changedMs: info.changedMs,
        pictureCount: pics.length,
        unattributed: info.legacyPrincipal === "device",
      };
    }),
  );
  return entries.sort((a, b) => b.changedMs - a.changedMs || a.title.localeCompare(b.title));
}

async function holdLegacyWriters(
  store: JournalStore,
  locks: JournalLocks,
  legacyOwner: string,
): Promise<{ readonly heads: readonly JournalHead[]; readonly release: () => void } | null> {
  const matching = (await store.allHeads()).filter((head) => head.owner === legacyOwner);
  const releases: (() => void)[] = [];
  try {
    for (const head of matching) {
      const release = await locks.take(head.writer);
      if (release === null) {
        for (const held of releases) held();
        return null;
      }
      releases.push(release);
    }
  } catch (error: unknown) {
    for (const held of releases) held();
    throw error;
  }
  return {
    heads: matching,
    release: () => {
      for (const held of releases) held();
    },
  };
}

/**
 * Atomically re-keys one preserved legacy owner (all its heads, texts, acts and pictures) into the
 * current principal after verifying eligibility, writer locks, and ownership continuity (`own.still()`).
 */
export async function adoptLegacyWork(
  store: JournalStore,
  locks: JournalLocks,
  legacyOwner: string,
  whose: () => string | null = principalNow,
): Promise<boolean> {
  const own = ownerNow(whose);
  const parsed = parseOwner(legacyOwner);
  if (parsed === null || own.principal === null) return false;
  if (!eligible(parsed.principal, parsed.server, own.principal)) return false;
  const held = await holdLegacyWriters(store, locks, legacyOwner);
  if (held === null) return false;
  try {
    const pics = await store.pictures(legacyOwner);
    if (held.heads.length === 0 && pics.length === 0) return false;
    // Re-verify ownership synchronously immediately before initiating the atomic write.
    if (!own.still()) return false;
    const to = ownerOf(own.principal, parsed.server, parsed.domain, parsed.entryId);
    const headIds = held.heads.map(({ id }) => id);
    try {
      await store.write({
        adoptOwner: { from: legacyOwner, to, principal: own.principal, headIds },
      });
    } catch (error: unknown) {
      if (error instanceof Error && error.message === LEGACY_HEADS_CHANGED) return false;
      throw error;
    }
    pagesChanged();
    tellAdopted();
    return true;
  } finally {
    held.release();
  }
}

/**
 * Atomically deletes one preserved legacy owner (all its heads, texts, acts and pictures) on the
 * person's explicit confirmation after verifying eligibility, writer locks, and `own.still()`.
 */
export async function discardLegacyWork(
  store: JournalStore,
  locks: JournalLocks,
  legacyOwner: string,
  whose: () => string | null = principalNow,
): Promise<boolean> {
  const own = ownerNow(whose);
  const parsed = parseOwner(legacyOwner);
  if (parsed === null || own.principal === null) return false;
  if (!eligible(parsed.principal, parsed.server, own.principal)) return false;
  const held = await holdLegacyWriters(store, locks, legacyOwner);
  if (held === null) return false;
  try {
    const pics = await store.pictures(legacyOwner);
    if (held.heads.length === 0 && pics.length === 0) return false;
    // Re-verify ownership synchronously immediately before initiating the atomic write.
    if (!own.still()) return false;
    const headIds = held.heads.map(({ id }) => id);
    try {
      await store.write({ discardOwner: { owner: legacyOwner, headIds } });
    } catch (error: unknown) {
      if (error instanceof Error && error.message === LEGACY_HEADS_CHANGED) return false;
      throw error;
    }
    pagesChanged();
    return true;
  } finally {
    held.release();
  }
}
