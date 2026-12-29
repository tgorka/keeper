/**
 * A drive opened on the Sync stone (all-in-river Epic 3, Story 3.3, E03-REQ-05): all that the Sync view
 * says of its domain, by the same component, with `Sync now` for that domain alone. Its files in two
 * versions are the very rows of the stone's list (`places/two-versions.ts`), and here all of them.
 *
 * It asks for no overview of its own: it stands on the one the places read (`signals.ts`), whose last
 * answer stays while a later read fails, and says so. Loaded by the press, from `places/sync.tsx` alone.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import { Coming, NotRead } from "@/components/coming";
import type { PlaceBodyProps, PlaceRow } from "@/components/graph-journey/places/contract";
import { FoldToggle, useFold } from "@/components/layout/list-fold";
import { SYNC_CONFLICT_TITLE } from "@/components/sync/conflict-copies";
import { DomainSync, FOLDED } from "@/components/sync/drives-sync-panel";
import { Button } from "@/components/ui/button";
import { formatRoomTimestamp } from "@/lib/format-time";
import { myDevicesSignal } from "@/lib/places/devices-signal";
import { owedStore } from "@/lib/places/owed-deletes";
import { lookUpAll, readSyncAgain, syncAnswers, syncSignal, useSignal } from "@/lib/places/signals";
import { type SyncAt, syncDrill } from "@/lib/places/sync";
import { conflictsOf, listedDrives } from "@/lib/places/sync-state";
import { versionRows, versionsLead } from "@/lib/places/two-versions";
import { typesElsewhere } from "@/lib/typing";

/** What stands beside a refusal: the figures below it are not of now. */
export const AS_READ_LAST = "What stands here is as it was read last.";

export function SyncStoneBody({ bodyKey, onTarget }: PlaceBodyProps) {
  const read = useSignal(syncSignal);
  const answers = useStore(syncAnswers, ({ count }) => count);
  const shown = useStore(syncDrill.store, ({ at }) => at) ?? undefined;
  const mine = useSignal(myDevicesSignal).value;
  // The rows say which of them a delete was sent of.
  useStore(owedStore);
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
    if (shown.file === null && shown.conflicts !== true && !several) return;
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
        versions={(drive) => {
          const one = listedDrives(read).find((it) => it.domain === found && it.drive === drive);
          return one === undefined ? null : (
            <>
              <p>{versionsLead(read, [one])}</p>
              <Versions
                label={`${SYNC_CONFLICT_TITLE}: ${one.name}`}
                files={conflictsOf(domain.domain, drive).map((conflict) =>
                  versionRows(conflict, read, one, mine?.devices ?? []),
                )}
                all={shown?.drive === drive.drive && shown.conflicts === true}
                onTarget={onTarget}
              />
            </>
          );
        }}
      />
    </div>
  );
}

/** The files of a drive in two versions, each with its rows as the stone's list has them. */
function Versions({
  label,
  files,
  all,
  onTarget,
}: {
  label: string;
  files: readonly PlaceRow[][];
  /** The person asked for the rest of them: none is folded away. */
  all: boolean;
  onTarget: PlaceBodyProps["onTarget"];
}) {
  const fold = useFold(files, { unfoldToAll: true, foldedTo: all ? files.length : FOLDED });
  const [refusal, setRefusal] = useState<{ row: string; text: string } | null>(null);
  return (
    <>
      <ul aria-label={label} className="flex flex-col gap-2">
        {fold.visible.map(([file, ...copies]) => (
          <li key={file.id} className="flex flex-col gap-1">
            <Version row={file} onTarget={onTarget} onRefuse={setRefusal} />
            <ul aria-label={`Versions of ${file.title}`} className="flex flex-col gap-1 pl-4">
              {copies.map((copy) => (
                <li key={copy.id}>
                  <Version row={copy} onTarget={onTarget} onRefuse={setRefusal} />
                  {refusal?.row === copy.id && (
                    <p role="alert" className="text-destructive text-xs">
                      {refusal.text}
                    </p>
                  )}
                </li>
              ))}
            </ul>
          </li>
        ))}
      </ul>
      <FoldToggle rows={files} fold={fold} label={label} />
    </>
  );
}

function Version({
  row,
  onTarget,
  onRefuse,
}: {
  row: PlaceRow;
  onTarget: PlaceBodyProps["onTarget"];
  onRefuse(why: { row: string; text: string } | null): void;
}) {
  const { id, title, detail, atMs, target, acts = [] } = row;
  const words = (
    <>
      <span className="min-w-0 break-words">{title}</span>
      {detail && (
        <span className="min-w-0 break-words text-muted-foreground text-xs">{detail}</span>
      )}
    </>
  );
  return (
    <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
      {target === undefined ? (
        <span className="flex min-w-0 flex-1 basis-40 flex-col">{words}</span>
      ) : (
        <button
          type="button"
          data-place-row={id}
          className="flex min-w-0 flex-1 basis-40 flex-col text-left hover:underline"
          onClick={() => onTarget(target, id)}
        >
          {words}
        </button>
      )}
      {atMs != null && (
        <time
          dateTime={new Date(atMs).toISOString()}
          className="shrink-0 text-muted-foreground text-xs"
        >
          {formatRoomTimestamp(atMs)}
        </time>
      )}
      {acts.map((act) => (
        <Button
          key={act.id}
          type="button"
          size="sm"
          variant="outline"
          className="shrink-0"
          aria-label={`${act.label} ${title}, ${detail}`}
          title={act.off ?? undefined}
          onClick={() => {
            onRefuse(act.off ? { row: id, text: act.off } : null);
            if (!act.off && act.target !== undefined) onTarget(act.target, id);
          }}
        >
          {act.label}
        </Button>
      ))}
    </div>
  );
}
