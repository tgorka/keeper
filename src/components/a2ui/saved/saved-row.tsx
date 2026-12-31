/**
 * One saved state in the list (D-125): its name, its time and what changed in it, which opens it; and `More`,
 * which opens into what can be done with it. On the person's own drive a removal is done at once, for it can
 * be undone; where others lose the file, or nothing brings it back, it is asked first.
 */
import { Ellipsis } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { plainLine, shownName } from "@/lib/stores/a2ui/saved-names";
import { type Since, sinceWords } from "@/lib/stores/a2ui/state-changes";
import { cn } from "@/lib/utils";
import { AskFirst } from "./ask-first";
import { HELD, resting } from "./gate";
import { intoSight } from "./list-place";
import type { Say } from "./notice-line";
import { RenameForm } from "./rename-form";
import { askedFirst, type RowActs, type RowEnd } from "./row-acts";
import { clockTime, fullTime, listTime } from "./times";
import { rowKey, type SavedRow } from "./use-panel-states";

/** What of a row is open under it. */
export type RowPart = "more" | "rename" | "ask";

/** The panel a row of every panel's list is of: what its title or its folder says. */
function panelOf(row: SavedRow): string | null {
  if (row.from === "device") return row.title;
  const folders = row.path.split("/");
  return shownName(folders[folders.length - 2] ?? "") || null;
}

const FIRST = { device: "First local copy", drive: "First saved state" } as const;

export function SavedListRow({
  row,
  since,
  everyPanel,
  tabbable,
  part,
  acts,
  rests,
  say,
  next,
  onPart,
  onHere,
  onOpen,
}: {
  row: SavedRow;
  /** `null` while it is looked for. */
  since: Since | null;
  /** Of every panel's list: it names its panel, and nothing is compared. */
  everyPanel: boolean;
  tabbable: boolean;
  part: RowPart | null;
  acts: RowActs;
  /** Nothing can be done with it now: an act runs, or it is not read again yet under its new name. */
  rests: boolean;
  say: Say;
  /** The row that has the focus once this one is gone. */
  next: string | null;
  onPart: (part: RowPart | null) => void;
  /** Something in it has the focus. */
  onHere: () => void;
  onOpen: () => void;
}) {
  const [failed, setFailed] = useState<string | null>(null);
  const key = rowKey(row);
  const id = useId();
  const opened = useRef<HTMLDivElement>(null);
  // All of what opened is seen, however low the row stands.
  useEffect(() => {
    if (part !== null && opened.current !== null) intoSight(opened.current);
  }, [part]);
  /** What was pressed stands open still, so that its end can be said there. */
  const stands = useRef(false);
  useLayoutEffect(() => {
    stands.current = part !== null;
    return () => {
      stands.current = false;
    };
  }, [part]);
  const panel = everyPanel ? panelOf(row) : null;
  const typed = row.from === "device" && row.typed;
  const follows = row.from === "drive" && row.nodeFollows;
  const more = row.from === "device" || row.place.writable;
  const asks = row.from === "device" || !row.place.own;
  const show = (which: RowPart | null) => {
    setFailed(null);
    onPart(which);
  };
  const done = (end: RowEnd) => {
    if (end === HELD) return;
    if (!stands.current) {
      // Another row may have opened by now: that one is left as it is.
      if (end === "ask") {
        if (row.from === "drive") say({ text: askedFirst(row) });
      } else if (end !== null) say({ text: end.late });
      return;
    }
    if (end === null) return show(null);
    // Others read the drive by now, or nobody can say that they do not.
    if (end === "ask") show("ask");
    else setFailed(end.why);
  };
  const remove = (asked: boolean) => void acts.remove(row, next, asked).then(done);
  const cancel = () => {
    show(null);
    // The button stands all the while.
    document.getElementById(`${id}-more`)?.focus();
  };

  return (
    <li onFocus={onHere} className={cn("rounded-md", part !== null && "bg-muted/40")}>
      <div className="flex min-w-0 items-center gap-1">
        <button
          type="button"
          data-saved-row={key}
          tabIndex={tabbable ? 0 : -1}
          onClick={onOpen}
          className="flex min-w-0 flex-1 flex-col gap-0.5 rounded-md px-2 py-2 text-left outline-none hover:bg-secondary focus-visible:bg-secondary focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
        >
          <span className="flex w-full min-w-0 flex-wrap items-baseline justify-between gap-x-3">
            <span className="min-w-0 break-words text-sm font-medium text-foreground">
              <bdi>{row.name}</bdi>
            </span>
            {row.at !== null && (
              <time
                dateTime={row.at.toISOString()}
                className="shrink-0 font-mono text-xs text-muted-foreground tabular-nums"
              >
                <span aria-hidden>{listTime(row.at)}</span>
                <span className="sr-only">, {fullTime(row.at)}</span>
              </time>
            )}
          </span>
          {(panel !== null || typed || follows || !everyPanel) && (
            <span className="min-w-0 break-words text-meta text-muted-foreground">
              <span className="sr-only">, </span>
              {panel !== null && <bdi>“{panel}”</bdi>}
              {!everyPanel && (since === null ? "Comparing…" : sinceWords(since, FIRST[row.from]))}
              {!everyPanel && since !== null && typeof since === "object" && (
                <span className="sr-only"> since the state before it</span>
              )}
              {typed && (panel !== null || !everyPanel) && " · "}
              {typed && "With what you typed"}
              {follows && (panel !== null || !everyPanel) && " · "}
              {follows && "Its node in the graph follows"}
            </span>
          )}
        </button>
        {more && (
          <Button
            id={`${id}-more`}
            type="button"
            variant="ghost"
            size="icon"
            data-saved-more={key}
            tabIndex={tabbable || part !== null ? 0 : -1}
            aria-label={`More for ${row.name}${row.at === null ? "" : ` at ${clockTime(row.at)}`}`}
            aria-expanded={part !== null}
            onClick={() => show(part === null ? "more" : null)}
            className="text-muted-foreground pointer-coarse:min-h-11"
          >
            <Ellipsis aria-hidden />
          </Button>
        )}
      </div>
      {part !== null && (
        <div ref={opened} data-saved-part>
          {part === "more" && (
            <div className="flex flex-wrap items-center gap-2 px-2 pt-1 pb-3">
              {row.from === "drive" && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  {...resting(rests)}
                  onClick={() => !rests && show("rename")}
                >
                  Rename…
                </Button>
              )}
              <Button
                type="button"
                variant="outline"
                size="sm"
                {...resting(rests)}
                aria-busy={rests}
                onClick={() => !rests && (asks ? show("ask") : remove(false))}
              >
                {row.from === "device" ? "Delete local copy…" : asks ? "Delete…" : "Delete"}
              </Button>
              {failed !== null && (
                <p role="alert" className="w-full text-sm font-medium text-destructive">
                  {failed}
                </p>
              )}
            </div>
          )}
          {part === "rename" && row.from === "drive" && (
            <RenameForm
              name={row.name}
              busy={acts.busy}
              failed={failed}
              onCancel={cancel}
              onRename={(name) => void acts.rename(row, name).then(done)}
            />
          )}
          {part === "ask" && (
            <AskFirst
              question={
                <>
                  Delete “<bdi>{row.name}</bdi>” from{" "}
                  {row.from === "device" ? "this device" : row.place.label}?
                </>
              }
              busy={acts.busy}
              failed={failed}
              onCancel={cancel}
              onDelete={() => remove(true)}
            >
              {row.from === "device" ? (
                <>
                  This copy{row.at === null ? "" : ` of ${fullTime(row.at)}`} is on this device
                  alone, and nothing brings it back.{typed && " What you typed goes with it."}
                </>
              ) : (
                <>
                  The file{" "}
                  <bdi>{plainLine(row.path.slice(row.path.lastIndexOf("/") + 1), 120)}</bdi> goes
                  for everybody who reads {row.place.label}.
                </>
              )}
            </AskFirst>
          )}
        </div>
      )}
    </li>
  );
}
