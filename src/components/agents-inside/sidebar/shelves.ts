/**
 * The shelves the store does not follow, read for the sidebar alone: Settled, Archived, and both of them
 * for a search. The store's own choice of a shelf is the map's, and stays as the person left it there.
 */
import { useEffect, useState } from "react";
import { useWindowInFront } from "@/hooks/use-in-front";
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import type { CompanionWorkflowsVm } from "@/lib/ipc/gen/CompanionWorkflowsVm";
import type { Shelf } from "@/lib/ipc/gen/Shelf";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { useCompanion } from "@/lib/stores/companion";
import { syncErrorMessage } from "@/lib/stores/sync";
import { once } from "./list-state";

const PAGE = 100;

/** Whether all of the shelf was read: only then is what is not in it known to be nowhere. */
export const readWhole = ({ rows, held, reading, failed }: ShelfRead): boolean =>
  !reading && failed === null && held !== null && rows.length >= held;

/** What a search reads of one shelf at the most. */
export const SEARCH_MOST = 2_000;

export interface ShelfRead {
  rows: readonly ThreadRowVm[];
  /** How many there are; `null` until keeper read them. */
  held: number | null;
  /** It is still being read. */
  reading: boolean;
  /** Why there is no more of it. */
  failed: string | null;
}

const NOTHING: ShelfRead = { rows: [], held: null, reading: false, failed: null };

/** The first `wanted` rows of `shelf`, read again when their number changed; `0` reads nothing. */
export function useShelfRows(shelf: Exclude<Shelf, "active">, wanted: number): ShelfRead {
  const [read, setRead] = useState<ShelfRead>(NOTHING);
  const count = useCompanion((s) => s.active?.counts[shelf] ?? null);
  const connected = useCompanion((s) => s.status?.connected === true);
  const reads = wanted > 0 && connected;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a changed count is an ask to read again.
  useEffect(() => {
    if (!reads) return;
    let live = true;
    setRead((had) => ({ ...had, reading: true, failed: null }));
    const pages = async () => {
      let rows: ThreadRowVm[] = [];
      let cursor: string | null = null;
      do {
        const page: Awaited<ReturnType<typeof one>> = await one(cursor);
        if (!live) return;
        rows = once(rows, page.rows);
        cursor = page.nextCursor;
        const reading = cursor !== null && rows.length < wanted;
        const now = { rows, held: page.counts[shelf], reading, failed: null };
        // Until all is read again, what was read before stands under it.
        setRead((had) => (reading ? { ...now, rows: once(rows, had.rows) } : now));
      } while (cursor !== null && rows.length < wanted);
    };
    const one = (cursor: string | null) =>
      coreClient().call("companion.threads", {
        shelf,
        limit: PAGE,
        ...(cursor === null ? {} : { cursor }),
      });
    pages().catch((raw: unknown) => {
      logFailure("companion.sidebar.shelf")(raw);
      if (!live) return;
      const failed = syncErrorMessage(raw, "These conversations could not be read.");
      setRead((had) => ({ ...had, reading: false, failed }));
    });
    return () => {
      live = false;
    };
  }, [shelf, wanted, reads, count]);
  return reads ? read : NOTHING;
}

const AGAIN_MS = 5_000;

/** The workflows of this device's T3 Code, followed while the sidebar is on screen and focused. */
export function useWorkflows(): { vm: CompanionWorkflowsVm | null; failed: string | null } {
  const connected = useCompanion((s) => s.status?.connected === true);
  const inFront = useWindowInFront();
  const [vm, setVm] = useState<CompanionWorkflowsVm | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  useEffect(() => {
    if (!connected) {
      setVm(null);
      return;
    }
    if (!inFront) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let revision: number | undefined;
    const follow = async () => {
      let wait = 0;
      try {
        const next = await coreClient().call(
          "companion.workflows",
          revision === undefined ? {} : { afterRevision: revision },
        );
        if (!live) return;
        // One that answers at once with nothing new is not asked in a circle.
        wait = next.revision === revision ? AGAIN_MS : 0;
        revision = next.revision;
        setVm(next);
        setFailed(null);
      } catch (raw: unknown) {
        if (!live) return;
        logFailure("companion.sidebar.workflows")(raw);
        setFailed(syncErrorMessage(raw, "The workflows could not be read."));
        wait = AGAIN_MS;
      }
      timer = setTimeout(() => void follow(), wait);
    };
    void follow();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [connected, inFront]);
  return { vm, failed };
}

const AGE_EVERY_MS = 30_000;

export function useNow(): number {
  const inFront = useWindowInFront();
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!inFront) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), AGE_EVERY_MS);
    return () => clearInterval(timer);
  }, [inFront]);
  return now;
}
