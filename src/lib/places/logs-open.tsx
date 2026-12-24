/**
 * A log opened from the map (graph-modules E05 S5, D-94): the module's fill of `node/open/v1`, its newest
 * lines in the frame every module opens in (`node-open.tsx`). A chunk of its own, which comes with the press.
 *
 * The lines are read at that press, masked in Rust as in a log that is sent, and held by this component
 * alone. They are text: no link in them is one, and nothing in them is run.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { countLabel } from "@/lib/count-label";
import { LOG_MASKS } from "@/lib/device-log";
import { logFailure } from "@/lib/failure";
import { logRead } from "@/lib/ipc/client";
import type { LogVm } from "@/lib/ipc/gen/LogVm";
import { syncErrorMessage } from "@/lib/stores/sync";
import { ago } from "./ago";
import { type LogAt, logAt } from "./log-at";

const MASKED = `In every line ${LOG_MASKS}. The rest stands as it was logged.`;

function Age({ atMs, own }: { atMs: number | null; own: boolean }) {
  if (atMs === null) return <>{own ? "" : ", sent, when is not known"}</>;
  return (
    <>
      {own ? ", last line " : ", sent "}
      <time dateTime={new Date(atMs).toISOString()} title={new Date(atMs).toLocaleString()}>
        {ago(Math.max(0, Date.now() - atMs))}
      </time>
    </>
  );
}

function Lines({ log: { lines, more, atMs }, own }: { log: LogVm; own: boolean }) {
  const list = useRef<HTMLElement>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each reading shows its newest line, the last.
  useEffect(() => {
    const { current } = list;
    if (current !== null) current.scrollTop = current.scrollHeight;
  }, [lines]);
  const count = countLabel(lines.length, { one: "line", many: "lines" });
  return (
    <>
      <p className="shrink-0 text-sm">
        {more ? `The newest ${count}` : count}
        <Age atMs={atMs} own={own} />
      </p>
      <section
        ref={list}
        aria-label="Lines of the log"
        // biome-ignore lint/a11y/noNoninteractiveTabindex: it scrolls, so the keys have to reach it.
        tabIndex={0}
        className="min-h-0 flex-1 overflow-auto rounded-md border bg-muted p-3"
      >
        {/* Each sign as it stands: a ligature would draw `::` and `***` as something else. */}
        <pre className="whitespace-pre-wrap break-words font-mono text-xs [font-variant-ligatures:none]">
          {lines.join("\n")}
        </pre>
      </section>
      <p className="shrink-0 text-muted-foreground text-xs">{MASKED}</p>
    </>
  );
}

type Answer = { log: LogVm } | { refusal: string } | null;

function OneLog({ domain, device }: LogAt) {
  const [answer, setAnswer] = useState<Answer>(null);
  const turn = useRef(0);
  const read = useCallback(() => {
    turn.current += 1;
    const mine = turn.current;
    setAnswer(null);
    const say = (next: Answer) => {
      if (mine === turn.current) setAnswer(next);
    };
    logRead(domain, device).then(
      (log) => say({ log }),
      (raw: unknown) => {
        logFailure("places.logs.open")(raw);
        say({ refusal: syncErrorMessage(raw, "keeper could not read this log.") });
      },
    );
  }, [domain, device]);
  useEffect(() => {
    read();
    return () => {
      turn.current += 1;
    };
  }, [read]);

  const own = device === null;
  return (
    <div className="flex h-full min-h-0 flex-col gap-3 p-4">
      {answer === null ? (
        <p role="status" className="text-muted-foreground">
          {own ? "Reading the log." : "Fetching the log."}
        </p>
      ) : "refusal" in answer ? (
        <p role="alert" className="break-words text-destructive">
          {answer.refusal}
        </p>
      ) : answer.log.lines.length === 0 ? (
        <p role="status">There is no line in this log.</p>
      ) : (
        <Lines log={answer.log} own={own} />
      )}
      {answer !== null && (
        <Button size="sm" variant="outline" className="self-start" onClick={read}>
          Read again
        </Button>
      )}
    </div>
  );
}

export function LogsOpen({ opened }: NodeSlotProps) {
  return opened === undefined ? null : <OneLog key={opened.id} {...logAt(opened.id)} />;
}
