/**
 * The Sync pane's drives: the sync of this device with the agents server for
 * the domains it holds in buckets (`keeper-files`). The server's line; per
 * domain its link, the changes its replica has not handed over, the files
 * waiting in its put queue and *Sync now*; per drive its folder here, what it
 * holds, its release mode, the upload write-back has in flight, the paths it
 * cannot send and the conflict copies.
 *
 * Rust decides every sentence and verdict (`keeper_files::sync_view`); this
 * module renders the view model and never composes a path — the folder is
 * revealed by naming the drive.
 *
 * `DrivesSyncPane` is the Sync view (desktop and phone) since git folder sync
 * ended (121.4): the Sync title over `DrivesSyncSection`.
 */

import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { HeldFiles } from "@/components/files/held-files";
import { UnreadableDrafts } from "@/components/files/unreadable-drafts";
import { FoldToggle, useFold } from "@/components/layout/list-fold";
import {
  SYNC_CONFLICT_NOTE,
  SYNC_CONFLICT_SENTENCE,
  SYNC_CONFLICT_TITLE,
} from "@/components/sync/conflict-copies";
import { Button } from "@/components/ui/button";
import { Lamp, type LampState } from "@/components/ui/lamp";
import { Progress } from "@/components/ui/progress";
import { ScrollArea } from "@/components/ui/scroll-area";
import { logFailure, sayFailure } from "@/lib/failure";
import {
  filesRemoveDeletedHere,
  filesSyncNow,
  filesSyncOverview,
  filesSyncReveal,
  graphSyncLine,
} from "@/lib/ipc/client";
import type { DomainSyncVm } from "@/lib/ipc/gen/DomainSyncVm";
import type { DriveSyncVm } from "@/lib/ipc/gen/DriveSyncVm";
import type { DrivesSyncVm } from "@/lib/ipc/gen/DrivesSyncVm";
import type { GraphSyncLineVm } from "@/lib/ipc/gen/GraphSyncLineVm";
import type { SyncLink } from "@/lib/ipc/gen/SyncLink";
import type { WriteBackProblemVm } from "@/lib/ipc/gen/WriteBackProblemVm";
import { isIpcError } from "@/lib/panel-kinds";
import type { NotSentAt } from "@/lib/places/sync-state";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { REVEAL_LABEL } from "@/lib/stores/platform";
import { syncErrorMessage } from "@/lib/stores/sync";

export const DRIVES_SYNC_TITLE = "Drives";
export const DRIVES_SYNC_PANE_TITLE = "Sync";
export const DRIVES_SYNC_NOW_LABEL = "Sync now";
export const DRIVES_SYNC_REVEAL_LABEL = REVEAL_LABEL;
export const DRIVES_SYNC_LOADING_SENTENCE = "Reading the drives on this device…";
export const DRIVES_SYNC_READ_FAILED = "The drives on this device could not be read.";
export const DRIVES_SYNC_NOW_FAILED = "Sync now did not run.";
export const DRIVES_SYNC_QUEUE_LABEL = "Waiting to be sent";
export const DRIVES_SYNC_PROBLEMS_LABEL = "Not sent from this folder";
export const DRIVES_SYNC_REMOVE_DELETED_LABEL = "Remove it here";
export const DRIVES_SYNC_REMOVE_DELETED_FAILED = "Could not remove this file here.";
export const DRIVES_SYNC_SETTLING_LABEL = "Still being written";
export const DRIVES_SYNC_UPLOAD_LABEL = "Upload";
/** How often the overview is read while it is on screen. */
export const DRIVES_SYNC_POLL_MS = 2_000;

const LINK_LAMP: Record<SyncLink, LampState> = {
  connected: "live",
  connecting: "working",
  offline: "fault",
  stopped: "idle",
};

/**
 * The overview, read now and every {@link DRIVES_SYNC_POLL_MS} while the
 * component is mounted and the window visible: the next read is scheduled
 * only after the last one answered, so a slow read never stacks, and a hidden
 * window reads nothing until it is shown again.
 */
export function useDrivesSync(intervalMs: number = DRIVES_SYNC_POLL_MS): {
  vm: DrivesSyncVm | null;
  error: string | null;
  refresh: () => Promise<void>;
} {
  const [vm, setVm] = useState<DrivesSyncVm | null>(null);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);

  const refresh = useCallback(async () => {
    try {
      const next = await filesSyncOverview();
      if (alive.current) {
        setVm(next);
        setError(null);
      }
    } catch (raw) {
      logFailure("files.syncOverview")(raw);
      if (alive.current) {
        // The last answer stands; the sentence says this read failed.
        setError(syncErrorMessage(raw, DRIVES_SYNC_READ_FAILED));
      }
    }
  }, []);

  useEffect(() => {
    alive.current = true;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const hidden = () => document.visibilityState === "hidden";
    const tick = () => {
      timer = null;
      if (!alive.current || hidden()) {
        return;
      }
      void refresh().then(() => {
        if (alive.current && !hidden() && timer === null) {
          timer = setTimeout(tick, intervalMs);
        }
      });
    };
    const onVisible = () => {
      if (!hidden() && timer === null) {
        tick();
      }
    };
    tick();
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      alive.current = false;
      clearTimeout(timer ?? undefined);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [refresh, intervalMs]);

  return { vm, error, refresh };
}

/** The drives part of the Sync surface, embeddable above the git folders. */
export function DrivesSyncSection() {
  const { vm, error, refresh } = useDrivesSync();
  return (
    <section
      aria-label={DRIVES_SYNC_TITLE}
      data-slot="drives-sync"
      className="flex flex-col gap-3 border-border border-b px-6 py-4"
    >
      <h2 className="font-heading text-sm font-semibold">{DRIVES_SYNC_TITLE}</h2>
      {error !== null && (
        <p role="alert" className="text-destructive text-sm">
          {error}
        </p>
      )}
      {vm === null ? (
        error === null && (
          <p className="text-muted-foreground text-sm">{DRIVES_SYNC_LOADING_SENTENCE}</p>
        )
      ) : (
        <>
          <p className="text-sm">
            {vm.server !== null && <span className="font-medium">{vm.server}: </span>}
            {vm.serverSentence}
          </p>
          {vm.empty !== null && <p className="text-muted-foreground text-sm">{vm.empty}</p>}
          {vm.domains.map((domain) => (
            <DomainSync key={domain.domain} domain={domain} onSynced={refresh} />
          ))}
        </>
      )}
    </section>
  );
}

/** The standalone pane: the Sync title over the drives. */
export function DrivesSyncPane() {
  return (
    <section
      aria-label={DRIVES_SYNC_PANE_TITLE}
      className="flex min-w-0 flex-1 flex-col border-border border-r bg-background last:border-r-0"
    >
      <header className="flex shrink-0 items-start justify-between gap-4 border-border border-b px-6 py-4">
        <h1 className="font-heading text-title">{DRIVES_SYNC_PANE_TITLE}</h1>
      </header>
      <ScrollArea fitWidth className="min-h-0 flex-1">
        <DrivesSyncSection />
      </ScrollArea>
    </section>
  );
}

/** What of a domain the person came for: the Sync stone brings it into sight. */
export interface SyncShown {
  /** `null`: a domain that could not be opened has none. */
  drive: string | null;
  file: NotSentAt | null;
  /** Its files in two versions, all of them. */
  conflicts?: boolean;
}

/** What the Sync stone adds to a domain; the view has none of it. */
interface OnTheStone {
  /** Marked with `data-shown`, and in sight though its list is folded. */
  shown?: SyncShown;
  /** The files of `drive` in two versions, each with its versions together, in the place of the copies' names. */
  versions?: (drive: DriveSyncVm) => ReactNode;
}

/** How many of a list stand while it is folded. */
export const FOLDED = 5;
const foldedWith = (index: number) => ({
  unfoldToAll: true,
  foldedTo: Math.max(FOLDED, index + 1),
});

export function DomainSync({
  domain,
  onSynced,
  shown,
  versions,
}: { domain: DomainSyncVm; onSynced: () => Promise<void> } & OnTheStone) {
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<{ ok: boolean; sentence: string } | null>(null);
  const file = shown?.file ?? null;
  const wanted = file !== null && "requestId" in file ? file.requestId : null;
  const queue = useFold(
    domain.queue.items,
    foldedWith(domain.queue.items.findIndex(({ requestId }) => requestId === wanted)),
  );
  const queueLabel = `${DRIVES_SYNC_QUEUE_LABEL}: ${domain.displayName}`;

  const syncNow = () => {
    setBusy(true);
    setOutcome(null);
    filesSyncNow(domain.domain)
      .then((done) => setOutcome({ ok: true, sentence: done.sentence }))
      .catch((raw: unknown) => {
        logFailure("files.syncNow")(raw);
        setOutcome({ ok: false, sentence: syncErrorMessage(raw, DRIVES_SYNC_NOW_FAILED) });
      })
      .finally(() => {
        setBusy(false);
        void onSynced();
      });
  };

  // Not read because of its link (the server does not know this device): that line says it all, and
  // nothing written here goes to the server meanwhile.
  const isSaid = domain.error === domain.linkSentence;
  const isLeft = domain.left === true;

  return (
    <article
      aria-label={domain.displayName}
      className="flex flex-col gap-2 rounded-md border border-border p-3 text-sm"
    >
      <div className="flex min-w-0 items-start justify-between gap-3">
        <div className="flex min-w-0 flex-col gap-0.5">
          <h3 className="flex items-center gap-2 font-medium">
            <Lamp state={LINK_LAMP[domain.link]} label={null} />
            <span className="truncate">{domain.displayName}</span>
          </h3>
          <p role="status">{domain.linkSentence}</p>
          {!isSaid && !isLeft && domain.writesSentence !== "" && (
            <p className="text-muted-foreground">{domain.writesSentence}</p>
          )}
        </div>
        {domain.error === null && !isLeft && (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="shrink-0"
            disabled={busy}
            aria-label={`${DRIVES_SYNC_NOW_LABEL}: ${domain.displayName}`}
            onClick={syncNow}
          >
            {DRIVES_SYNC_NOW_LABEL}
          </Button>
        )}
      </div>
      {outcome !== null && (
        <p role={outcome.ok ? "status" : "alert"} className={outcome.ok ? "" : "text-destructive"}>
          {outcome.sentence}
        </p>
      )}
      {domain.error !== null && !isSaid && (
        <p role="alert" className="text-destructive">
          {domain.error}
        </p>
      )}
      {domain.error === null && !isLeft && <GraphLine domain={domain} />}
      {domain.queue.sentence !== null && (
        <div className="flex flex-col gap-1">
          <p>{domain.queue.sentence}</p>
          <ul aria-label={queueLabel} className="flex flex-col gap-1">
            {queue.visible.map((put) => (
              <li
                key={put.requestId}
                className="flex flex-col"
                data-shown={put.requestId === wanted || undefined}
              >
                <span className="flex min-w-0 items-baseline justify-between gap-3">
                  <span className="min-w-0 flex-1 truncate font-mono text-xs" title={put.name}>
                    {put.drive}: {put.name}
                  </span>
                  <span className="shrink-0 font-mono text-muted-foreground text-xs">
                    {put.size}
                  </span>
                </span>
                <span
                  className={
                    put.refused ? "text-destructive text-xs" : "text-muted-foreground text-xs"
                  }
                >
                  {put.sentence}
                </span>
              </li>
            ))}
          </ul>
          <FoldToggle rows={domain.queue.items} fold={queue} label={queueLabel} />
        </div>
      )}
      {domain.noDrive !== null && <p className="text-muted-foreground">{domain.noDrive}</p>}
      {domain.drives.map((drive) => (
        <DriveSync
          key={drive.drive}
          domain={domain}
          drive={drive}
          onChanged={onSynced}
          shown={shown?.drive === drive.drive ? shown : undefined}
          versions={versions}
        />
      ))}
      <UnreadableDrafts
        domain={domain.domain}
        drafts={domain.unreadableDrafts}
        onChanged={onSynced}
      />
    </article>
  );
}

/**
 * The domain's graph edits waiting to reach the server, and why its graph queue is locked when
 * it is: Rust's sentences (`graph_sync_line`), read with each overview. Nothing where the graph
 * is not part of the build or no edit waits.
 */
function GraphLine({ domain }: { domain: DomainSyncVm }) {
  const [line, setLine] = useState<GraphSyncLineVm | null>(null);
  // A new overview (every poll, and after Sync now) reads the line again.
  useEffect(() => {
    let live = true;
    graphSyncLine(domain.domain).then(
      (next) => {
        if (live) setLine(next);
      },
      // `unsupported`: the graph is not part of this build, so there is nothing to say.
      (raw: unknown) => {
        if (!isIpcError(raw) || raw.code !== "unsupported") logFailure("graph.syncLine")(raw);
        if (live) setLine(null);
      },
    );
    return () => {
      live = false;
    };
  }, [domain]);
  if (line === null) return null;
  return (
    <>
      {line.caption !== null && <p data-testid="drives-sync-graph">{line.caption}</p>}
      {line.locked !== null && (
        <p role="alert" className="text-destructive">
          {line.locked}
        </p>
      )}
    </>
  );
}

function DriveSync({
  domain,
  drive,
  onChanged,
  shown,
  versions,
}: { domain: DomainSyncVm; drive: DriveSyncVm; onChanged: () => unknown } & OnTheStone) {
  const canReveal = useCapabilitiesStore((s) => s.capabilities.revealInFileManager);
  const { card, upload } = drive;
  const writeBack = card.writeBack;
  const label = `${drive.drive} (${domain.displayName})`;
  return (
    <section
      aria-label={label}
      className="flex flex-col gap-1 border-border border-t pt-2"
      data-shown={(shown?.file === null && shown.conflicts !== true) || undefined}
    >
      <h4 className="font-medium">{drive.drive}</h4>
      <div className="flex min-w-0 items-center justify-between gap-3">
        <p className="min-w-0 flex-1 truncate font-mono text-xs" title={drive.folderLine}>
          {drive.folderLine}
        </p>
        {drive.hasFolder && canReveal && (
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="shrink-0"
            aria-label={`${DRIVES_SYNC_REVEAL_LABEL}: ${label}`}
            onClick={() => {
              filesSyncReveal(domain.domain, drive.drive).catch(
                sayFailure("files.syncReveal", DRIVES_SYNC_REVEAL_LABEL),
              );
            }}
          >
            {DRIVES_SYNC_REVEAL_LABEL}
          </Button>
        )}
      </div>
      <p>{drive.holdingsSentence}</p>
      <p className="text-muted-foreground">{drive.releaseSentence}</p>
      {drive.arriving !== null && <p role="status">{drive.arriving}</p>}
      {card.modeSentence !== null && <p role="status">{card.modeSentence}</p>}
      {card.warning !== null && <p role="status">{card.warning}</p>}
      {card.error !== null && (
        <p role="alert" className="text-destructive">
          {card.error}
        </p>
      )}
      {upload !== null && (
        <div className="flex flex-col gap-1">
          <Progress
            value={upload.percent}
            aria-label={`${DRIVES_SYNC_UPLOAD_LABEL}: ${label}`}
            aria-valuenow={upload.percent}
            aria-valuetext={`${upload.sentence} ${upload.path}: ${upload.percent}%`}
          />
          <p className="flex min-w-0 items-baseline gap-1.5 text-muted-foreground text-xs">
            <span className="shrink-0">{upload.sentence}</span>
            <span className="min-w-0 flex-1 truncate font-mono" title={upload.path}>
              {upload.path}
            </span>
            <span className="shrink-0 font-mono">{upload.percent}%</span>
          </p>
        </div>
      )}
      {writeBack !== null && (
        <>
          {writeBack.warning !== null && <p role="status">{writeBack.warning}</p>}
          {writeBack.error !== null && (
            <p role="alert" className="text-destructive">
              {writeBack.error}
            </p>
          )}
          {writeBack.settling.length > 0 && (
            <PathList
              title={DRIVES_SYNC_SETTLING_LABEL}
              label={`${DRIVES_SYNC_SETTLING_LABEL}: ${label}`}
              paths={writeBack.settling}
            />
          )}
          {writeBack.problems.length > 0 && (
            <Problems
              domain={domain.domain}
              drive={drive.drive}
              problems={writeBack.problems}
              label={`${DRIVES_SYNC_PROBLEMS_LABEL}: ${label}`}
              shown={shown?.file ?? null}
              onChanged={onChanged}
            />
          )}
          {writeBack.conflicts.length > 0 && (
            <div
              className="flex flex-col gap-1 outline-none"
              data-shown={shown?.conflicts || undefined}
            >
              <p className="font-medium">{SYNC_CONFLICT_TITLE}</p>
              {versions === undefined ? (
                <>
                  <p role="status" className="text-destructive">
                    {SYNC_CONFLICT_SENTENCE}
                  </p>
                  <PathList
                    title={null}
                    label={`${SYNC_CONFLICT_TITLE}: ${label}`}
                    paths={writeBack.conflicts}
                  />
                  <p className="text-muted-foreground">{SYNC_CONFLICT_NOTE}</p>
                </>
              ) : (
                versions(drive)
              )}
            </div>
          )}
        </>
      )}
      <HeldFiles
        domain={domain.domain}
        drive={drive.drive}
        held={card.held}
        onChanged={onChanged}
      />
      <UnreadableDrafts
        domain={domain.domain}
        drafts={card.unreadableDrafts}
        onChanged={onChanged}
      />
    </section>
  );
}

function PathList({
  title,
  label,
  paths,
}: {
  title: string | null;
  label: string;
  paths: string[];
}) {
  const fold = useFold(paths, { unfoldToAll: true, foldedTo: FOLDED });
  return (
    <div className="flex flex-col gap-1 text-muted-foreground">
      {title !== null && <p>{title}</p>}
      <ul aria-label={label}>
        {fold.visible.map((path) => (
          <li key={path} className="break-all font-mono text-xs">
            {path}
          </li>
        ))}
      </ul>
      <FoldToggle rows={paths} fold={fold} label={label} />
    </div>
  );
}

function Problems({
  domain,
  drive,
  problems,
  label,
  shown,
  onChanged,
}: {
  domain: string;
  drive: string;
  problems: WriteBackProblemVm[];
  label: string;
  shown: NotSentAt | null;
  onChanged: () => unknown;
}) {
  const [removing, setRemoving] = useState<string | null>(null);
  const wanted = shown !== null && "path" in shown ? shown.path : null;
  const fold = useFold(problems, foldedWith(problems.findIndex(({ path }) => path === wanted)));
  return (
    <div className="flex flex-col gap-1">
      <p className="font-medium">{DRIVES_SYNC_PROBLEMS_LABEL}</p>
      <ul aria-label={label} className="flex flex-col gap-1">
        {fold.visible.map((line) => (
          <li
            key={`${line.problem}:${line.escaped ?? line.path}`}
            data-shown={line.path === wanted || undefined}
            className="flex min-w-0 flex-wrap items-start justify-between gap-x-3 gap-y-1"
          >
            <div className="min-w-48 flex-1">
              <span className="break-all font-mono text-xs">{line.escaped ?? line.path}</span>
              <span className="block text-muted-foreground">{line.sentence}</span>
            </div>
            {line.problem === "openUnknown" && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="shrink-0"
                disabled={removing === line.path}
                aria-label={`${DRIVES_SYNC_REMOVE_DELETED_LABEL}: ${line.escaped ?? line.path}`}
                onClick={() => {
                  setRemoving(line.path);
                  void filesRemoveDeletedHere(domain, drive, line.path)
                    .then(() => onChanged())
                    .catch(sayFailure("files.removeDeletedHere", DRIVES_SYNC_REMOVE_DELETED_FAILED))
                    .finally(() => setRemoving((cur) => (cur === line.path ? null : cur)));
                }}
              >
                {DRIVES_SYNC_REMOVE_DELETED_LABEL}
              </Button>
            )}
          </li>
        ))}
      </ul>
      <FoldToggle rows={problems} fold={fold} label={label} />
    </div>
  );
}
