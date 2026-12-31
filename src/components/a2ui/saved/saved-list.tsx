/**
 * The saved states of a panel as a list (D-125): on each drive first, then `Kept on this device`, the newest
 * first in each. A row says its name, its time and what changed since the one before it, and opens the state
 * to read; its `More` gives it another name or deletes it.
 *
 * Up, Down, Home and End move between the rows of all groups, which are one stop of the Tab key. A part that
 * could not be read says so and is asked again by a press; it is never shown as "none". Where a person is in
 * the list outlives a new name, a removal and an open state.
 */
import {
  type KeyboardEvent,
  type ReactNode,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { mayBe } from "@/lib/stores/a2ui/saved-files";
import { placeKey } from "@/lib/stores/a2ui/saved-places";
import { letGoOfArrived, savesThatWait } from "@/lib/stores/a2ui/saves-on-their-way";
import { newestFirst } from "@/lib/stores/a2ui/state-changes";
import { cn } from "@/lib/utils";
import type { Gate } from "./gate";
import { LeftPanels } from "./left-panels";
import {
  focusOn,
  intoSight,
  isHere,
  isLost,
  type Scrolled,
  scrolledNow,
  useBelowSight,
} from "./list-place";
import type { Say } from "./notice-line";
import { rowActs } from "./row-acts";
import { type RowPart, SavedListRow } from "./saved-row";
import { type PanelStates, rowKey, type SavedRow } from "./use-panel-states";
import { useSince } from "./use-since";

export interface SavedListProps {
  readonly states: PanelStates & { reload: () => Promise<unknown> };
  /** The key of the row that has the focus as the list is shown; the newest without one. */
  readonly at: string | null;
  /** It is on the screen: the focus goes to its row then. */
  readonly shown: boolean;
  /** The panel's; `null` for every panel's: a row then names its panel, and nothing is compared. */
  readonly surfaceId: string | null;
  readonly onOpen: (row: SavedRow) => void;
  /** Says what was done, where the bar or the dialog says such things. */
  readonly say: Say;
  /** Of the bar or the dialog: what is done here goes through it. */
  readonly gate: Gate;
}

function Failed({ children, onRetry }: { children: ReactNode; onRetry: () => void }) {
  return (
    <div role="alert" className="flex flex-wrap items-center gap-2 px-3 py-2 text-sm">
      <span className="min-w-0 flex-1">{children}</span>
      <Button type="button" variant="outline" size="sm" onClick={onRetry}>
        Retry
      </Button>
    </div>
  );
}

function Group({
  title,
  count,
  headingRef,
  children,
}: {
  title: string;
  /** `null` where it could not be read. */
  count: number | null;
  headingRef?: (heading: HTMLElement | null) => void;
  children: ReactNode;
}) {
  const heading = useId();
  return (
    <section aria-labelledby={heading} className="flex flex-col pb-1">
      <h4
        ref={headingRef}
        id={heading}
        className="sticky top-0 z-10 flex items-baseline gap-2 bg-(--pane-ground) px-3 pt-3 pb-1.5 text-sm font-semibold group-data-[layout=slot]/pane:static"
      >
        {title}
        {count !== null && (
          <span className="font-mono text-xs font-normal text-muted-foreground tabular-nums">
            {count}
          </span>
        )}
      </h4>
      {children}
    </section>
  );
}

const NO_ROWS: readonly SavedRow[] = [];

export function SavedList({ states, at, shown, surfaceId, onOpen, say, gate }: SavedListProps) {
  const { device, drives, drivesFailed, reload } = states;
  const everyPanel = surfaceId === null;
  const [box, setBox] = useState<HTMLDivElement | null>(null);
  const top = useRef<HTMLHeadingElement>(null);
  /** What was deleted and is in the last reading still. */
  const [hidden, setHidden] = useState<ReadonlySet<string>>(new Set());
  // Once it is in none any more: a state that comes back after that is seen.
  useEffect(() => {
    const local = device === null || device === "failed" ? NO_ROWS : device.states;
    const read = [...local, ...(drives ?? []).flatMap((group) => group.states)].map(rowKey);
    setHidden((was) => {
      const still = [...was].filter((key) => read.includes(key));
      return still.length === was.size ? was : new Set(still);
    });
  }, [device, drives]);
  /** What got another name, as it was read before: a new reading has a new row for it. */
  const [renamed, setRenamed] = useState<ReadonlySet<SavedRow>>(new Set());
  const kept = useMemo(
    () =>
      device === null || device === "failed"
        ? NO_ROWS
        : device.states.filter((row) => !hidden.has(rowKey(row))),
    [device, hidden],
  );
  const onDrives = useMemo(
    () =>
      (drives ?? []).map((group) => {
        const states = group.states.filter((row) => !hidden.has(rowKey(row)));
        return { ...group, states: newestFirst(states) };
      }),
    [drives, hidden],
  );
  const groups = useMemo<readonly (readonly SavedRow[])[]>(
    () => [...onDrives.map((group) => group.states), kept],
    [onDrives, kept],
  );
  const since = useSince(groups, !everyPanel);
  const rows = useMemo(() => groups.flat(), [groups]);
  const keys = useMemo(() => rows.map(rowKey), [rows]);
  const [moved, setMoved] = useState<string | null>(null);
  const [opened, setOpen] = useState<{ readonly key: string; readonly part: RowPart } | null>(null);
  const closeLeft = useRef<(() => boolean) | null>(null);
  // Its row may be gone by now.
  const open = opened !== null && keys.includes(opened.key) ? opened : null;
  const wanted = moved ?? at;
  const stop = wanted !== null && keys.includes(wanted) ? wanted : (keys[0] ?? null);
  const reading = device === null || drives === null;

  const places = ["this device", ...onDrives.map(({ place }) => place.label)].join(" or on ");
  const sent = surfaceId === null ? [] : savesThatWait(surfaceId);
  const files = onDrives.flatMap((group) => group.states);
  const arrived = sent.filter(({ path }) => files.some((file) => mayBe(file.path, path)));
  const waits = sent.filter((one) => !arrived.includes(one));
  useEffect(() => letGoOfArrived(arrived));
  // Only a drive that was read tells that a file is not there yet.
  const arriving = waits.filter((one) =>
    onDrives.some(
      ({ place, failed }) => failed === null && placeKey(place) === placeKey(one.place),
    ),
  );

  const [keptHeading, setKeptHeading] = useState<HTMLElement | null>(null);
  const keptBelow = useBelowSight(keptHeading, box);

  const rowOf = (key: string) =>
    [...(box?.querySelectorAll<HTMLElement>("[data-saved-row]") ?? [])].find(
      (one) => one.dataset.savedRow === key,
    );

  // Hidden while a state is open, it would begin at its top again.
  const left = useRef<Scrolled | null>(null);
  useLayoutEffect(() => {
    if (!shown || left.current === null) return;
    left.current.box.scrollTop = left.current.top;
    left.current = null;
  }, [shown]);

  // The focus is given once each time the list comes up, when there is what to give it to.
  const given = useRef(false);
  if (!shown) given.current = false;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the rows are read from the page
  useEffect(() => {
    if (!shown || given.current || box === null || (reading && stop === null)) return;
    // A row that was asked for by name may still be on its way from the drive.
    if (reading && at !== null && !keys.includes(at)) return;
    given.current = true;
    const row = stop === null ? null : rowOf(at !== null && keys.includes(at) ? at : stop);
    if (row) focusOn(row);
    else top.current?.focus();
  }, [shown, reading, stop, at, box]);

  // After something was done with a row: the focus to the one named, once the list is drawn without it.
  const [goal, setGoal] = useState<{ readonly key: string | null; readonly lost: boolean } | null>(
    null,
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: once for each goal, over the rows as they are then
  useEffect(() => {
    // Only where it is here still, or nowhere: the person may be typing in the panel by now.
    if (goal === null || !(goal.lost ? isLost : isHere)(box)) return;
    const row = rowOf(goal.key ?? "") ?? (stop === null ? undefined : rowOf(stop));
    if (row) focusOn(row);
    else top.current?.focus();
  }, [goal]);
  const acts = rowActs({
    gate,
    reload,
    say,
    goTo: (key, lost) => {
      if (lost === undefined || isLost(box)) setMoved(key);
      setGoal({ key, lost: lost !== undefined });
    },
    hide: (key, gone) =>
      setHidden(
        (was) => new Set([...[...was].filter((one) => one !== key), ...(gone ? [key] : [])]),
      ),
    renamed: (row) => setRenamed((was) => new Set([...was, row])),
  });

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Escape" && !event.nativeEvent.isComposing) {
      if (open !== null) {
        // The innermost first: what is open under a row, before the list.
        event.preventDefault();
        event.stopPropagation();
        if (acts.busy) return;
        setOpen(null);
        const more = [...(box?.querySelectorAll<HTMLElement>("[data-saved-more]") ?? [])];
        more.find((one) => one.dataset.savedMore === open.key)?.focus();
        return;
      }
      if (closeLeft.current?.()) {
        event.preventDefault();
        event.stopPropagation();
        return;
      }
    }
    const on = (event.target as HTMLElement).closest<HTMLElement>(
      "[data-saved-row], [data-saved-more]",
    )?.dataset;
    const from = keys.indexOf(on?.savedRow ?? on?.savedMore ?? "");
    if (from < 0) return;
    const to = { ArrowDown: from + 1, ArrowUp: from - 1, Home: 0, End: keys.length - 1 }[event.key];
    if (to === undefined) return;
    event.preventDefault();
    event.stopPropagation();
    const key = keys[Math.min(Math.max(to, 0), keys.length - 1)];
    const row = key === undefined ? undefined : rowOf(key);
    if (row === undefined) return;
    setMoved(key ?? null);
    focusOn(row);
  };
  const jump = () => {
    const [first] = kept;
    const row = first && rowOf(rowKey(first));
    if (!row) return;
    setMoved(rowKey(first));
    row.focus({ preventScroll: true });
    if (keptHeading !== null) intoSight(keptHeading, "atTop");
  };
  const again = () => void reload();
  const shownRows = (group: readonly SavedRow[]) => (
    // biome-ignore lint/a11y/noRedundantRoles: WebKit drops a list's role once its markers are styled away
    <ul role="list" className="m-0 flex list-none flex-col gap-0.5 px-1 py-0">
      {group.map((row, index) => {
        const key = rowKey(row);
        const place = keys.indexOf(key);
        return (
          <SavedListRow
            key={key}
            row={row}
            since={since(row, group[index + 1])}
            everyPanel={everyPanel}
            tabbable={key === stop}
            part={open?.key === key ? open.part : null}
            acts={acts}
            rests={acts.busy || renamed.has(row)}
            say={say}
            next={keys[place + 1] ?? keys[place - 1] ?? null}
            onPart={(part) => setOpen(part === null ? null : { key, part })}
            onHere={() => setMoved(key)}
            onOpen={() => {
              left.current = scrolledNow(box);
              setOpen(null);
              setMoved(null);
              onOpen(row);
            }}
          />
        );
      })}
    </ul>
  );
  // "None" is said only where every part of it was read.
  const none =
    !reading &&
    rows.length === 0 &&
    waits.length === 0 &&
    device !== "failed" &&
    !drivesFailed &&
    onDrives.every(({ failed }) => failed === null);
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the arrow keys move between its rows
    <div
      ref={setBox}
      data-saved-list
      className="flex min-h-0 flex-1 flex-col overflow-y-auto [scrollbar-width:thin]"
      onKeyDown={onKeyDown}
    >
      <h3 ref={top} tabIndex={-1} className="sr-only">
        Saved states
      </h3>
      {arriving.map(({ path, name, place }) => (
        <p key={path} className="px-3 pt-3 text-sm text-muted-foreground">
          <bdi className="font-medium text-foreground">{name}</bdi> has not arrived on {place.label}{" "}
          yet.
        </p>
      ))}
      {onDrives.map(({ place, states: saved, failed }) =>
        failed === null && saved.length === 0 ? null : (
          <Group
            key={placeKey(place)}
            title={`Saved on ${place.label}`}
            count={failed === null ? saved.length : null}
          >
            {failed === null ? (
              shownRows(saved)
            ) : (
              <Failed onRetry={again}>
                Couldn’t load the saved states on {place.label}. {failed}
              </Failed>
            )}
          </Group>
        ),
      )}
      {drivesFailed && (
        <Failed onRetry={again}>Couldn’t load the saved states on your drives.</Failed>
      )}
      {device === "failed" ? (
        <Failed onRetry={again}>Couldn’t load the saved states on this device.</Failed>
      ) : (
        kept.length > 0 && (
          <Group title="Kept on this device" count={kept.length} headingRef={setKeptHeading}>
            {shownRows(kept)}
            <p className="px-3 pt-1 text-meta text-muted-foreground">
              These stay on this device alone, for up to 30 days.
            </p>
          </Group>
        )
      )}
      {device !== null && device !== "failed" && device.typedDropped > 0 && (
        <p className="px-3 pb-2 text-meta text-muted-foreground">
          {device.typedDropped === 1
            ? "One kept state with text you typed, of this panel or another, is no longer kept."
            : `${device.typedDropped} kept states with text you typed, of this panel or others, are no longer kept.`}
        </p>
      )}
      {none && (
        <p className="px-3 py-2 text-sm text-muted-foreground">
          {everyPanel
            ? `keeper sees no saved states on ${places}.`
            : `keeper sees no saved states of this panel on ${places}. Save a state to come back to it.`}
        </p>
      )}
      {everyPanel && device !== null && device !== "failed" && device.left.length > 0 && (
        <LeftPanels
          left={device.left}
          reload={reload}
          say={say}
          gate={gate}
          box={box}
          closeRef={closeLeft}
        />
      )}
      <p
        role="status"
        className={cn("px-3 py-2 text-sm text-muted-foreground", !reading && "sr-only")}
      >
        {reading ? "Reading…" : ""}
      </p>
      {keptBelow && (
        <div className="pointer-events-none sticky bottom-0 z-10 flex justify-center pb-2">
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="pointer-events-auto"
            onClick={jump}
          >
            Jump to device copies
          </Button>
        </div>
      )}
    </div>
  );
}
