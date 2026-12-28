/**
 * A drive opened on the Sync stone (all-in-river Epic 3, Story 3.3, E03-REQ-05): all that the Sync view
 * says of its domain, by the same component, with `Sync now` for that domain alone. A file in two
 * versions leads where its row on the stone's list leads.
 *
 * It asks for no overview of its own: it stands on the one the places read (`signals.ts`), whose last
 * answer stays while a later read fails, and says so. Loaded by the press, from `places/sync.tsx` alone.
 */
import { useEffect, useMemo, useRef } from "react";
import { useStore } from "zustand";
import { Coming, NotRead } from "@/components/coming";
import type { PlaceBodyProps } from "@/components/graph-journey/places/contract";
import { DomainSync } from "@/components/sync/drives-sync-panel";
import { leadTo } from "@/lib/places/leads";
import { lookUpAll, readSyncAgain, syncAnswers, syncSignal, useSignal } from "@/lib/places/signals";
import { type SyncAt, syncDrill } from "@/lib/places/sync";
import { conflictLead, conflictsOf } from "@/lib/places/sync-state";
import { typesElsewhere } from "@/lib/typing";

/** What stands beside a refusal: the figures below it are not of now. */
export const AS_READ_LAST = "What stands here is as it was read last.";

export function SyncStoneBody({ bodyKey, onTarget }: PlaceBodyProps) {
  const read = useSignal(syncSignal);
  const answers = useStore(syncAnswers, ({ count }) => count);
  const shown = useStore(syncDrill.store, ({ at }) => at) ?? undefined;
  const found = read.vm?.domains.find(({ domain }) => domain === bodyKey);
  // Another value for each answer, as the view has with each of its own: the line of the graph's edits
  // is read again by it, and may change while the overview says the same.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `answers` is that other answer.
  const domain = useMemo(() => found && { ...found }, [found, answers]);

  useEffect(() => (bodyKey === undefined ? undefined : lookUpAll(bodyKey)), [bodyKey]);

  const root = useRef<HTMLDivElement>(null);
  const landed = useRef<SyncAt | null>(null);
  const several = (domain?.drives.length ?? 0) > 1;
  // Once for each press, and only where the way is not clear already: a domain with one drive opens on it.
  useEffect(() => {
    if (shown === undefined || shown === landed.current) return;
    landed.current = shown;
    if (shown.file === null && !several) return;
    const at = root.current?.querySelector<HTMLElement>("[data-shown]");
    if (at == null) return;
    at.scrollIntoView({ block: shown.file === null ? "start" : "center" });
    // It may come after a while: nobody who writes by then is taken out of it.
    if (typesElsewhere(root.current)) return;
    at.tabIndex = -1;
    at.focus({ preventScroll: true });
  }, [shown, several]);

  if (domain === undefined) {
    return read.failed !== null ? (
      <NotRead what="This drive" onAgain={readSyncAgain} />
    ) : (
      <Coming what="this drive" />
    );
  }
  return (
    <div ref={root} className="flex min-w-0 flex-col gap-3 text-sm">
      {read.failed !== null && (
        <p role="alert" className="text-destructive">
          {read.failed} {AS_READ_LAST}
        </p>
      )}
      <DomainSync
        domain={domain}
        onSynced={readSyncAgain}
        shown={shown}
        onConflict={(drive, path, row) => {
          const conflict = conflictsOf(domain.domain, drive).find(({ copies }) =>
            copies.includes(path),
          );
          if (conflict !== undefined) onTarget(leadTo(conflictLead(conflict, read)), row);
        }}
      />
    </div>
  );
}
