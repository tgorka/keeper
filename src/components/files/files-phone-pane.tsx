/**
 * The Files surface on a phone (Epic 66, Story 66.3, FR-464…FR-466, AD-200;
 * Story 118.4, Story 119.5).
 *
 * One column, one thing at a time: the keeper-files drive roots, then one drive's
 * browser. Pull-to-refresh and the header Refresh control run a phone round
 * (`files_phone_round`) and reload the roots.
 */

import type { LucideIcon } from "lucide-react";
import { ChevronLeft, ChevronRight, Lock, RefreshCw, WifiOff } from "lucide-react";
import {
  type ReactNode,
  type PointerEvent as ReactPointerEvent,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { useStore } from "zustand";
import { ReadOnlyRootBrowser, useReadOnlyRoots } from "@/components/files/read-only-root";
import {
  FILES_NO_PROFILES_SENTENCE,
  FILES_PANE_TITLE,
  FILES_READING_SENTENCE,
  FILES_REFRESH_LABEL,
} from "@/components/layout/files-pane";
import { OFFLINE_PILL_TEXT } from "@/components/layout/sidebar-pane";
import { Button } from "@/components/ui/button";
import { IconHint } from "@/components/ui/tooltip";
import { logFailure } from "@/lib/failure";
import type { ReadOnlyRootVm } from "@/lib/ipc/client";
import { filesPhoneRound } from "@/lib/ipc/client";
import { listenFilesCardsChanged } from "@/lib/ipc/files-cards-events";
import { useShellOffline } from "@/lib/stores/account-status";
import { useIsReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { filesTargetStore } from "@/lib/stores/files-target";
import { syncErrorMessage } from "@/lib/stores/sync";
import { cn } from "@/lib/utils";

/** What the listing says while a pull's fetch is in flight. */
export const FILES_PHONE_REFRESHING_SENTENCE = "Fetching from the remote…";

/** How far a pull has to travel before release fetches (the shell's refresh threshold). */
export const FILES_PHONE_PULL_THRESHOLD_PX = 64;

/** Test ids: the pull zone and the status line. */
export const FILES_PHONE_PULL_TESTID = "files-phone-pull";
export const FILES_PHONE_STATUS_TESTID = "files-phone-status";

/** Names the root list body, so a test and the measure rig find it. */
export const FILES_PHONE_PROFILES_SLOT = "files-phone-profiles";

/** A drive root's row in the list of folders: `${testid}-${domain}-${drive}`. */
export const FILES_PHONE_READ_ONLY_ROW_TESTID = "files-phone-read-only-row";

/** One 44 pt row: a glyph, a name, what the trailing cell says. */
function Row({
  label,
  icon: Icon,
  trailing,
  testId,
  onPress,
}: {
  label: string;
  icon: LucideIcon;
  trailing?: ReactNode;
  testId?: string;
  onPress: () => void;
}) {
  return (
    <li>
      <button
        type="button"
        data-testid={testId}
        onClick={onPress}
        className="flex min-h-11 w-full min-w-0 items-center gap-3 px-4 text-left text-sm outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <Icon className="size-5 shrink-0 text-muted-foreground" aria-hidden />
        <span className="min-w-0 flex-1 truncate">{label}</span>
        {trailing}
      </button>
    </li>
  );
}

export function FilesPhonePane() {
  const offline = useShellOffline();
  const reduced = useIsReducedCapabilityPlatform();

  const [rootsReload, setRootsReload] = useState(0);
  const readOnlyRoots = useReadOnlyRoots(rootsReload);
  const [readOnly, setReadOnly] = useState<ReadOnlyRootVm | null>(null);
  /** Rust's sentence for the last thing that went wrong: one sink, one line. */
  const [notice, setNotice] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  // "Open in Files" from another view: open the drive the waiting target names; its browser takes
  // the target and goes to the folder.
  const target = useStore(filesTargetStore, (s) => s.target);
  useEffect(() => {
    const root = readOnlyRoots?.find(
      (candidate) => candidate.domain === target?.domain && candidate.drive === target?.drive,
    );
    if (root !== undefined) {
      setNotice(null);
      setReadOnly(root);
    }
  }, [target, readOnlyRoots]);

  const title = readOnly !== null ? readOnly.label : FILES_PANE_TITLE;
  const beneath = readOnly !== null ? FILES_PANE_TITLE : null;

  const back = () => {
    setNotice(null);
    if (readOnly !== null) {
      setReadOnly(null);
    }
  };

  // A round that nobody pressed for sent what waited, or found something: the drive's card is read again.
  useEffect(() => {
    let gone = false;
    let unlisten: (() => void) | undefined;
    listenFilesCardsChanged(() => setRootsReload((n) => n + 1)).then((off) => {
      if (gone) off();
      else unlisten = off;
    }, logFailure("phoneFiles.listenCards"));
    return () => {
      gone = true;
      unlisten?.();
    };
  }, []);

  const refresh = useCallback(async () => {
    if (readOnly === null || refreshing) {
      return;
    }
    setRefreshing(true);
    setNotice(null);
    let failure: string | null = null;
    try {
      try {
        const sentences = await filesPhoneRound();
        if (sentences.length > 0) {
          failure = sentences.join(" ");
        }
      } catch (raw: unknown) {
        logFailure("phoneFiles.phoneRound")(raw);
        failure = syncErrorMessage(raw);
      }
      if (failure !== null) {
        setNotice(failure);
      }
      setRootsReload((n) => n + 1);
    } finally {
      setRefreshing(false);
    }
  }, [readOnly, refreshing]);

  const scrollRef = useRef<HTMLDivElement>(null);
  const pullRef = useRef<{ pointerId: number; startY: number } | null>(null);
  const [pullDy, setPullDy] = useState<number | null>(null);
  const onPullDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (pullRef.current !== null || (scrollRef.current?.scrollTop ?? 0) > 0) {
      return;
    }
    pullRef.current = { pointerId: e.pointerId, startY: e.clientY };
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const onPullMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const pull = pullRef.current;
    if (pull === null || e.pointerId !== pull.pointerId) {
      return;
    }
    setPullDy(Math.max(e.clientY - pull.startY, 0));
  };
  const onPullEnd = (e: ReactPointerEvent<HTMLDivElement>) => {
    const pull = pullRef.current;
    if (pull === null || e.pointerId !== pull.pointerId) {
      return;
    }
    pullRef.current = null;
    setPullDy(null);
    if (e.type === "pointerup" && e.clientY - pull.startY >= FILES_PHONE_PULL_THRESHOLD_PX) {
      void refresh();
    }
  };

  const body =
    readOnly !== null ? (
      <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
        <div
          aria-hidden="true"
          data-testid={FILES_PHONE_PULL_TESTID}
          className="absolute top-0 right-0 left-5 z-10 h-6 touch-none"
          onPointerDown={onPullDown}
          onPointerMove={onPullMove}
          onPointerUp={onPullEnd}
          onPointerCancel={onPullEnd}
          onLostPointerCapture={onPullEnd}
        />
        {(refreshing || (pullDy !== null && pullDy >= FILES_PHONE_PULL_THRESHOLD_PX)) && (
          <div
            role="status"
            className="flex shrink-0 items-center justify-center gap-2 py-1 text-muted-foreground text-xs"
          >
            <RefreshCw
              aria-hidden="true"
              className={cn("size-4", refreshing && "motion-safe:animate-spin")}
            />
            <span>{FILES_PHONE_REFRESHING_SENTENCE}</span>
          </div>
        )}
        <div
          ref={scrollRef}
          className="flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto [contain:layout_paint]"
        >
          <ReadOnlyRootBrowser
            key={`${readOnly.domain}/${readOnly.drive}`}
            root={readOnly}
            titled={false}
            phone
            reloadSignal={rootsReload}
            onDriveDeleted={() => {
              setReadOnly(null);
              setRootsReload((n) => n + 1);
            }}
          />
        </div>
      </div>
    ) : (
      <div
        data-slot={FILES_PHONE_PROFILES_SLOT}
        className="min-h-0 flex-1 overflow-y-auto [contain:layout_paint]"
      >
        {readOnlyRoots === null ? (
          <p className="px-4 py-3 text-muted-foreground text-sm">{FILES_READING_SENTENCE}</p>
        ) : readOnlyRoots.length === 0 ? (
          <p className="px-4 py-3 text-muted-foreground text-sm">{FILES_NO_PROFILES_SENTENCE}</p>
        ) : (
          <ul className="divide-y divide-border">
            {readOnlyRoots.map((root) => (
              <Row
                key={`${root.domain}/${root.drive}`}
                label={root.label}
                icon={Lock}
                testId={`${FILES_PHONE_READ_ONLY_ROW_TESTID}-${root.domain}-${root.drive}`}
                trailing={
                  <ChevronRight className="size-4 shrink-0 text-muted-foreground" aria-hidden />
                }
                onPress={() => {
                  setNotice(null);
                  setReadOnly(root);
                }}
              />
            ))}
          </ul>
        )}
      </div>
    );

  return (
    <section
      aria-label={FILES_PANE_TITLE}
      className="flex min-h-0 min-w-0 flex-1 flex-col bg-background"
    >
      <header className="flex min-h-11 shrink-0 items-center gap-1 border-border border-b pr-2 pl-1">
        {beneath !== null ? (
          <button
            type="button"
            aria-label={`Back to ${beneath}`}
            onClick={back}
            className="flex h-11 min-w-11 shrink-0 items-center gap-0.5 pr-2 pl-1 text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <ChevronLeft className="size-5" aria-hidden="true" />
            <span className="max-w-24 truncate text-sm">{beneath}</span>
          </button>
        ) : null}
        <h1 className="min-w-0 flex-1 truncate px-2 font-heading text-title">{title}</h1>
        {readOnly !== null && (
          <IconHint label={FILES_REFRESH_LABEL}>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="size-11"
              aria-label={FILES_REFRESH_LABEL}
              disabled={refreshing}
              onClick={() => void refresh()}
            >
              <RefreshCw
                aria-hidden="true"
                className={cn(refreshing && "motion-safe:animate-spin")}
              />
            </Button>
          </IconHint>
        )}
      </header>
      {reduced && offline && (
        <div
          role="status"
          data-testid="offline-pill"
          className="flex shrink-0 items-start gap-2 border-border border-b bg-held/10 px-3 py-2 text-held text-xs"
        >
          <WifiOff aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
          <span>{OFFLINE_PILL_TEXT}</span>
        </div>
      )}
      {notice !== null && (
        <p
          role="alert"
          data-testid={FILES_PHONE_STATUS_TESTID}
          className="shrink-0 border-border border-b bg-destructive/10 px-4 py-2 text-destructive text-sm"
        >
          {notice}
        </p>
      )}
      {body}
    </section>
  );
}
