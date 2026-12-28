/**
 * The saved states of a panel as a list (D-125): on each drive first, then `Kept on this device`, the newest
 * first in each. A row says its name and its time and opens the state to read; nothing here changes one.
 *
 * Up, Down, Home and End move between the rows of all groups, which are one stop of the Tab key. A part that
 * could not be read says so and is asked again by a press; it is never shown as "none".
 */
import { type KeyboardEvent, type ReactNode, useEffect, useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { mayBe } from "@/lib/stores/a2ui/saved-files";
import { shownName } from "@/lib/stores/a2ui/saved-names";
import { placeKey } from "@/lib/stores/a2ui/saved-places";
import { letGoOfArrived, savesThatWait } from "@/lib/stores/a2ui/saves-on-their-way";
import { cn } from "@/lib/utils";
import { fullTime, listTime } from "./times";
import { type PanelStates, rowKey, type SavedRow } from "./use-panel-states";

export interface SavedListProps {
  readonly states: PanelStates & { reload: () => Promise<unknown> };
  /** The key of the row that has the focus as the list is shown; the newest without one. */
  readonly at: string | null;
  /** It is on the screen: the focus goes to its row then. */
  readonly shown: boolean;
  /** The panel's; `null` for every panel's: a row then names its panel. */
  readonly surfaceId: string | null;
  readonly onOpen: (row: SavedRow) => void;
}

/** The panel a row of every panel's list is of: what its title or its folder says. */
function panelOf(row: SavedRow): string | null {
  if (row.from === "device") return row.title;
  const folders = row.path.split("/");
  return shownName(folders[folders.length - 2] ?? "") || null;
}

function Row({
  row,
  tabbable,
  everyPanel,
  onOpen,
}: {
  row: SavedRow;
  tabbable: boolean;
  everyPanel: boolean;
  onOpen: () => void;
}) {
  const panel = everyPanel ? panelOf(row) : null;
  const typed = row.from === "device" && row.typed;
  return (
    <li>
      <button
        type="button"
        data-saved-row={rowKey(row)}
        tabIndex={tabbable ? 0 : -1}
        onClick={onOpen}
        className="flex w-full min-w-0 flex-col gap-0.5 rounded-md px-2 py-2 text-left outline-none hover:bg-secondary focus-visible:bg-secondary focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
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
              <span className="sr-only">{fullTime(row.at)}</span>
            </time>
          )}
        </span>
        {(panel !== null || typed) && (
          <span className="min-w-0 break-words text-meta text-muted-foreground">
            {panel !== null && <bdi>“{panel}”</bdi>}
            {panel !== null && typed && " · "}
            {typed && "With what you typed"}
          </span>
        )}
      </button>
    </li>
  );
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

function Group({ title, count, children }: { title: string; count: number; children: ReactNode }) {
  const heading = useId();
  return (
    <section aria-labelledby={heading} className="flex flex-col pb-3">
      <h4
        id={heading}
        className="sticky top-0 z-10 flex items-baseline gap-2 bg-(--pane-ground) px-3 py-1.5 text-sm font-semibold group-data-[layout=slot]/pane:static"
      >
        {title}
        <span className="font-mono text-xs font-normal text-muted-foreground tabular-nums">
          {count}
        </span>
      </h4>
      {children}
    </section>
  );
}

export function SavedList({ states, at, shown, surfaceId, onOpen }: SavedListProps) {
  const { device, drives, drivesFailed, reload } = states;
  const everyPanel = surfaceId === null;
  const box = useRef<HTMLDivElement>(null);
  const top = useRef<HTMLHeadingElement>(null);
  const kept = device === null || device === "failed" ? [] : device.states;
  const files = (drives ?? []).flatMap((group) => group.states);
  const rows: SavedRow[] = [...files, ...kept];
  const keys = rows.map(rowKey);
  const [moved, setMoved] = useState<string | null>(null);
  const wanted = moved ?? at;
  const stop = wanted !== null && keys.includes(wanted) ? wanted : (keys[0] ?? null);
  const reading = device === null || drives === null;
  const groups = drives ?? [];
  const places = ["this device", ...groups.map(({ place }) => place.label)].join(" or on ");
  const sent = surfaceId === null ? [] : savesThatWait(surfaceId);
  const arrived = sent.filter(({ path }) => files.some((file) => mayBe(file.path, path)));
  const waits = sent.filter((one) => !arrived.includes(one));
  useEffect(() => letGoOfArrived(arrived));
  // Only a drive that was read tells that a file is not there yet.
  const arriving = waits.filter((one) =>
    groups.some(({ place, failed }) => failed === null && placeKey(place) === placeKey(one.place)),
  );

  const rowOf = (key: string) =>
    [...(box.current?.querySelectorAll<HTMLElement>("[data-saved-row]") ?? [])].find(
      (one) => one.dataset.savedRow === key,
    );
  // The focus is given once each time the list comes up, when there is what to give it to.
  const given = useRef(false);
  if (!shown) given.current = false;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the rows are read from the page
  useEffect(() => {
    if (!shown || given.current || (reading && stop === null)) return;
    // A row that was asked for by name may still be on its way from the drive.
    if (reading && at !== null && !keys.includes(at)) return;
    given.current = true;
    const row = stop === null ? null : rowOf(at !== null && keys.includes(at) ? at : stop);
    (row ?? top.current)?.focus();
  }, [shown, reading, stop, at]);

  const onKeyDown = (event: KeyboardEvent) => {
    const from = keys.indexOf(
      (event.target as HTMLElement).closest<HTMLElement>("[data-saved-row]")?.dataset.savedRow ??
        "",
    );
    if (from < 0) return;
    const to = { ArrowDown: from + 1, ArrowUp: from - 1, Home: 0, End: keys.length - 1 }[event.key];
    if (to === undefined) return;
    event.preventDefault();
    event.stopPropagation();
    const key = keys[Math.min(Math.max(to, 0), keys.length - 1)];
    if (key === undefined) return;
    setMoved(key);
    rowOf(key)?.focus();
  };
  const again = () => void reload();
  const shownRows = (group: readonly SavedRow[]) => (
    // biome-ignore lint/a11y/noRedundantRoles: WebKit drops a list's role once its markers are styled away
    <ul role="list" className="m-0 flex list-none flex-col gap-0.5 px-1 py-0">
      {group.map((row) => (
        <Row
          key={rowKey(row)}
          row={row}
          tabbable={rowKey(row) === stop}
          everyPanel={everyPanel}
          onOpen={() => {
            setMoved(null);
            onOpen(row);
          }}
        />
      ))}
    </ul>
  );
  // "None" is said only where every part of it was read.
  const none =
    !reading &&
    rows.length === 0 &&
    waits.length === 0 &&
    device !== "failed" &&
    !drivesFailed &&
    drives.every(({ failed }) => failed === null);
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the arrow keys move between its rows
    <div
      ref={box}
      className="flex min-h-0 flex-1 flex-col overflow-y-auto pt-2"
      onKeyDown={onKeyDown}
    >
      <h3 ref={top} tabIndex={-1} className="sr-only">
        Saved states
      </h3>
      {arriving.map(({ path, name, place }) => (
        <p key={path} className="px-3 pb-2 text-sm text-muted-foreground">
          <bdi className="font-medium text-foreground">{name}</bdi> has not arrived on {place.label}{" "}
          yet.
        </p>
      ))}
      {(drives ?? []).map(({ place, states: saved, failed }) =>
        failed === null && saved.length === 0 ? null : (
          <Group key={placeKey(place)} title={`Saved on ${place.label}`} count={saved.length}>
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
          <Group title="Kept on this device" count={kept.length}>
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
      <p
        role="status"
        className={cn("px-3 py-2 text-sm text-muted-foreground", !reading && "sr-only")}
      >
        {reading ? "Reading…" : ""}
      </p>
    </div>
  );
}
