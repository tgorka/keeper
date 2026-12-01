/**
 * The `run` panel kind (story 124.3; Story 59.13's run-in-strip).
 *
 * Tasks' contribution to the panel strip, bound through
 * `src/lib/contributions/panels.tsx`: one recorded execution, not its task
 * configuration, with the Tasks pane's own wording for its outcome and report.
 * Facts are read from task history; its ledger is paged independently, so a
 * missing ledger never hides the run's report. Folded panels perform no reads.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { taskOutcomeText, taskReportText } from "@/components/layout/tasks-pane";
import { Button } from "@/components/ui/button";
import { logFailure } from "@/lib/failure";
import {
  type PanelTargetVm,
  syncTaskHistory,
  syncTaskRunLog,
  syncTasks,
  type TaskRunLogVm,
  type TaskRunVm,
  type TaskVm,
} from "@/lib/ipc/client";
import { isIpcError, type PanelKindBinding } from "@/lib/panel-kinds";
import { settingsUiStore } from "@/lib/stores/settings-ui";

/** Resolution is tied to both identities, so old facts never flash on a new run. */
export type RunResolution =
  | { status: "resolved"; task: TaskVm | null; run: TaskRunVm; taskId: string; runId: number }
  | { status: "unresolved"; reason: string; taskId: string; runId: number };

function useRunResolution(target: PanelTargetVm | null, folded: boolean): RunResolution | null {
  const taskId = target?.kind === "run" ? target.taskId : null;
  const runId = target?.kind === "run" ? target.runId : null;
  const [resolution, setResolution] = useState<RunResolution | null>(null);
  useEffect(() => {
    if (taskId === null || runId === null || folded) return;
    let live = true;
    setResolution(null);
    void Promise.all([
      syncTaskHistory(taskId, 50),
      // The run still resolves without its task's name; the listing is a nicety.
      syncTasks().catch((error: unknown) => {
        logFailure("panel.syncTasks")(error);
        return null;
      }),
    ])
      .then(([runs, listing]) => {
        if (!live) return;
        const run = runs.find((entry) => entry.id === runId);
        setResolution(
          run
            ? {
                status: "resolved",
                task: listing?.tasks.find((task) => task.id === taskId) ?? null,
                run,
                taskId,
                runId,
              }
            : {
                status: "unresolved",
                reason: `Run ${runId} is no longer in the task record.`,
                taskId,
                runId,
              },
        );
      })
      .catch((cause: unknown) => {
        logFailure("panel.resolveRun")(cause);
        if (live)
          setResolution({
            status: "unresolved",
            reason: isIpcError(cause) ? cause.message : String(cause),
            taskId,
            runId,
          });
      });
    return () => {
      live = false;
    };
  }, [taskId, runId, folded]);
  return !folded && resolution?.taskId === taskId && resolution.runId === runId ? resolution : null;
}

const RUN_LOG_PAGE_BYTES = 65_536;
const RUN_LOG_WINDOW_BYTES = 1_048_576;

/** Chunks remain separate so a prepend can anchor the previously visible chunk,
 * even when eviction removes content below it. Never infer changes from text. */
function RunLog({ runId }: { runId: number }) {
  const [chunks, setChunks] = useState<{ id: number; text: string; bytes: number }[]>([]);
  const [page, setPage] = useState<TaskRunLogVm | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [olderWindow, setOlderWindow] = useState(false);
  const [changed, setChanged] = useState(false);
  const viewport = useRef<HTMLElement>(null);
  const sequence = useRef(0);
  const pending = useRef(false);
  const anchor = useRef<{ element: Element; top: number } | "tail" | null>(null);
  const read = useCallback(
    async (cursor: number | null, previous: TaskRunLogVm | null): Promise<void> => {
      if (pending.current) return;
      pending.current = true;
      const mine = ++sequence.current;
      setLoading(true);
      setError(null);
      try {
        let next = await syncTaskRunLog(runId, cursor, RUN_LOG_PAGE_BYTES);
        let reset = cursor === null;
        if (mine !== sequence.current) return;
        if (
          previous &&
          (next.modifiedMs !== previous.modifiedMs ||
            next.totalBytes !== previous.totalBytes ||
            next.path !== previous.path)
        ) {
          setChanged(true);
          setChunks([]);
          setPage(null);
          next = await syncTaskRunLog(runId, null, RUN_LOG_PAGE_BYTES);
          if (mine !== sequence.current) return;
          reset = true;
        }
        const box = viewport.current;
        const visible =
          box &&
          [...box.children].find(
            (child) => child.getBoundingClientRect().bottom > box.getBoundingClientRect().top,
          );
        anchor.current = reset
          ? "tail"
          : visible
            ? {
                element: visible,
                top: visible.getBoundingClientRect().top,
              }
            : null;
        const chunk = {
          id: mine,
          text: next.text,
          bytes: new TextEncoder().encode(next.text).byteLength,
        };
        setChunks((current) => {
          const result = reset ? [chunk] : [chunk, ...current];
          let bytes = result.reduce((sum, item) => sum + item.bytes, 0);
          while (bytes > RUN_LOG_WINDOW_BYTES && result.length > 1) {
            const removed = result.pop();
            if (removed) bytes -= removed.bytes;
          }
          return result;
        });
        if (reset) {
          setOlderWindow(false);
          setChanged(false);
        } else {
          setOlderWindow(true);
        }
        setPage(next);
      } catch (cause: unknown) {
        logFailure("panel.runLog")(cause);
        if (mine === sequence.current) setError(isIpcError(cause) ? cause.message : String(cause));
      } finally {
        if (mine === sequence.current) {
          pending.current = false;
          setLoading(false);
        }
      }
    },
    [runId],
  );
  useEffect(() => {
    void read(null, null);
    return () => {
      sequence.current += 1;
      pending.current = false;
    };
  }, [read]);
  useLayoutEffect(() => {
    if (chunks.length === 0) return;
    const box = viewport.current;
    const saved = anchor.current;
    if (saved === "tail") {
      if (box) box.scrollTop = box.scrollHeight;
    } else if (box && saved?.element.isConnected) {
      box.scrollTop += saved.element.getBoundingClientRect().top - saved.top;
    }
    anchor.current = null;
  }, [chunks]);
  return (
    <section aria-label="Log" className="min-w-0 border-border border-t pt-3">
      <h3 className="text-sm leading-5">Log</h3>
      {page?.changedFiles === 0 && (
        <p className="text-muted-foreground text-xs">No files changed.</p>
      )}
      <div className="flex min-h-8 flex-wrap items-center gap-2 text-xs">
        {page?.nextCursor != null && !changed && (
          <Button
            size="sm"
            variant="ghost"
            disabled={loading}
            onClick={() => void read(page.nextCursor, page)}
          >
            {loading ? "Loading older…" : "Load older"}
          </Button>
        )}
        {page && page.nextCursor === null && <span>Beginning of log</span>}
        {olderWindow || changed ? (
          <>
            <span>{changed ? "Log changed." : "Older log content"}</span>
            <Button
              size="sm"
              variant="ghost"
              disabled={loading}
              onClick={() => void read(null, null)}
            >
              {changed ? "Reload latest" : "Return to latest"}
            </Button>
          </>
        ) : page?.nextCursor != null ? (
          <span>Showing latest log content</span>
        ) : null}
      </div>
      {error && (
        <div role="alert" className="text-sm [overflow-wrap:anywhere]">
          <Button
            size="sm"
            variant="ghost"
            onClick={() => {
              settingsUiStore.getState().revealSection("tasks");
              settingsUiStore.getState().setSettingsOpen(true);
            }}
          >
            Settings → Tasks
          </Button>
          <p>{error}</p>
          <Button
            size="sm"
            variant="ghost"
            disabled={loading}
            onClick={() => void read(page?.nextCursor ?? null, page)}
          >
            Retry
          </Button>
        </div>
      )}
      {loading && !page && <p role="status">Loading log…</p>}
      {page && (
        <section
          ref={viewport}
          aria-label="Run log"
          // biome-ignore lint/a11y/noNoninteractiveTabindex: WKWebView needs an explicit focus stop to keyboard-scroll this read-only region; Return to latest is absent on the initial tail and focuses the wrong scroll ancestor, while a widget role would misrepresent the log.
          tabIndex={0}
          className="mt-2 h-80 min-h-0 max-h-[480px] overflow-y-auto rounded-[5px] border border-border bg-background p-2 font-mono text-xs leading-5 outline-none [overflow-anchor:none] focus-visible:ring-2 focus-visible:ring-ring"
        >
          {chunks.map((chunk) => (
            <pre key={chunk.id} className="whitespace-pre-wrap font-mono [overflow-wrap:anywhere]">
              {chunk.text}
            </pre>
          ))}
        </section>
      )}
      {page?.path && (
        <p className="mt-2 font-mono text-xs leading-5 [overflow-wrap:anywhere]">{page.path}</p>
      )}
    </section>
  );
}

function RunPanelBody({ resolution, runId }: { resolution: RunResolution | null; runId: number }) {
  return (
    <div className="flex min-w-0 flex-col gap-3 overflow-y-auto p-3 text-sm leading-5">
      {resolution === null ? (
        <p>Reading run…</p>
      ) : resolution.status === "unresolved" ? (
        <p>{resolution.reason}</p>
      ) : (
        <div className="flex min-w-0 flex-col gap-1 [overflow-wrap:anywhere]">
          <p>{taskOutcomeText(resolution.run)}</p>
          <p>Started {new Date(resolution.run.startedMs).toLocaleString()}</p>
          <p>
            Duration:{" "}
            {resolution.run.finishedMs === null
              ? "Running"
              : `${resolution.run.finishedMs - resolution.run.startedMs} ms`}
          </p>
          <p>Host: {resolution.run.host || "No host recorded"}</p>
          <p>Trigger: {resolution.run.trigger ?? "Not recorded"}</p>
          <p>
            Lateness:{" "}
            {resolution.run.lateByMs === null ? "Not recorded" : `${resolution.run.lateByMs} ms`}
          </p>
          <p className="w-full whitespace-pre-wrap">
            {taskReportText(resolution.run) ?? "No run report was recorded"}
          </p>
          {resolution.task?.copySource && (
            <p className="font-mono text-xs">Source: {resolution.task.copySource}</p>
          )}
          {resolution.task?.copyDestination && (
            <p className="font-mono text-xs">Destination: {resolution.task.copyDestination}</p>
          )}
          {resolution.task?.ledgerPath && (
            <p className="font-mono text-xs">Ledger: {resolution.task.ledgerPath}</p>
          )}
        </div>
      )}
      <RunLog runId={runId} />
    </div>
  );
}

/** The `run` kind, as `src/lib/contributions/panels.tsx` binds it. */
export const RUN_PANEL: PanelKindBinding<RunResolution> = {
  useResolution: useRunResolution,
  // The task's name once resolved, its immutable id until then.
  name(target, resolution) {
    if (target.kind !== "run") {
      return null;
    }
    const task = resolution?.status === "resolved" ? resolution.task : null;
    return `Run ${target.runId} · ${task?.description?.trim() ? task.description : target.taskId}`;
  },
  ownsRow: () => false,
  // A run's heading belongs to the frame's row; file viewers own theirs.
  heading: true,
  body: ({ target, resolution }) =>
    target.kind === "run" ? (
      <RunPanelBody
        key={`${target.taskId}:${target.runId}`}
        runId={target.runId}
        resolution={resolution}
      />
    ) : null,
};
