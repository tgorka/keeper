/**
 * The rows of the stone `History`, pure: what was visited, by day, the newest first. They come with
 * the stone itself (`place-stone.tsx`), for nothing shows them before.
 */
import type { HistoryVisit, PlaceIcon, PlaceRow } from "./contract";
import { count } from "./history-place";
import { searchId } from "./kept-search-stone";
import { narrowing } from "./own-faces";

export interface HistoryRowsInput {
  visits: readonly HistoryVisit[];
  /** Any moment of today. */
  today: number;
  /** The drive a node's link is of. */
  driveOf(link: string): PlaceRow["drive"];
  /** A feature's own icon; `undefined` where it is not here now. */
  placeIcon(id: string): PlaceIcon | undefined;
  /** Go there, through the row `row`. */
  go(visit: HistoryVisit, row: string): void;
  remove(atMs: number): Promise<void>;
}

const two = (n: number) => String(n).padStart(2, "0");

/** A day of the person's own clock: `2026-12-23`. */
const dayOf = (ms: number): string => {
  const at = new Date(ms);
  return `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}`;
};

function dayTitle(ms: number, today: number): string {
  const now = new Date(today);
  const day = dayOf(ms);
  if (day === dayOf(today)) return "Today";
  const before = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1).getTime();
  if (day === dayOf(before)) return "Yesterday";
  const at = new Date(ms);
  const name = (options: Intl.DateTimeFormatOptions) => at.toLocaleDateString("en", options);
  const date = `${name({ weekday: "long" })} ${at.getDate()} ${name({ month: "long" })}`;
  return at.getFullYear() === now.getFullYear() ? date : `${date} ${at.getFullYear()}`;
}

/**
 * The rows' ids: what was visited, and which time it was. Not its moment: whoever goes to the newest
 * one from here is there again, which moves it, and Back returns to its row.
 */
function idsOf(visits: readonly HistoryVisit[]): ReadonlyMap<HistoryVisit, string> {
  const times = new Map<string, number>();
  const ids = new Map<HistoryVisit, string>();
  for (const visit of [...visits].reverse()) {
    const { what } = visit;
    const key =
      what.kind === "search" ? searchId(what.question) : what.kind === "node" ? what.link : what.id;
    const time = (times.get(key) ?? 0) + 1;
    times.set(key, time);
    ids.set(visit, `visit:${time}:${key}`);
  }
  return ids;
}

/** A row for each day, and its visits under it. */
export function historyRows(input: HistoryRowsInput): PlaceRow[] {
  const { visits, today, driveOf, placeIcon, go, remove } = input;
  const ids = idsOf(visits);
  const days = new Map<string, HistoryVisit[]>();
  for (const visit of visits) {
    const day = dayOf(visit.atMs);
    const its = days.get(day);
    if (its === undefined) days.set(day, [visit]);
    else its.push(visit);
  }
  return [...days].flatMap(([day, its]): PlaceRow[] => [
    {
      id: `day:${day}`,
      title: dayTitle(its[0].atMs, today),
      detail: count(its.length),
      icon: "clock",
    },
    ...its.map((visit): PlaceRow => {
      const { what, title, atMs } = visit;
      const at = new Date(atMs);
      const id = ids.get(visit) ?? "";
      const [kind, icon, drive]: [string, PlaceIcon, PlaceRow["drive"]] =
        what.kind === "place"
          ? ["Feature", placeIcon(what.id) ?? "pin", null]
          : what.kind === "search"
            ? ["Search", "search", narrowing(what.question).drive]
            : what.folder
              ? ["Folder", "folder", driveOf(what.link)]
              : ["File", "file", driveOf(what.link)];
      return {
        id,
        title,
        detail: `${kind} · ${two(at.getHours())}:${two(at.getMinutes())}`,
        icon,
        drive,
        inset: true,
        // Never `{ to: "place" }`: a feature that is listed so measures itself (`showing`).
        target: { to: "elsewhere", run: () => go(visit, id) },
        acts: [
          {
            id: "remove",
            label: "Remove",
            run: async () => {
              await remove(atMs);
              return null;
            },
          },
        ],
      };
    }),
  ]);
}
