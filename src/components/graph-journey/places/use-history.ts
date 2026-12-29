/**
 * Where the person was, kept on this device (MW/AD-5): the live document as the place `History`, and
 * what is written to it as they walk. What is written goes to keeper on this device alone, never
 * into a log, and the map waits for none of it.
 */
import { type RefObject, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { nodeLink } from "@/lib/links/keeper-link";
import { FEATURE_STONE } from "../pressed";
import type { SearchQuestion } from "../search-question";
import type { HistoryDoc, HistoryVisit, PlaceIcon, PlacesPort, PlaceVm, Visited } from "./contract";
import { HISTORY_PLACE, historyPlace } from "./history-place";
import { askingFirst } from "./own-faces";
import { type Came, sameFocus } from "./use-walk";
import { asks } from "./visits";

type HistoryPort = NonNullable<PlacesPort["history"]>;

const NEVER = () => () => {};
const NO_FEEDS: readonly PlaceVm[] = [];
const NO_VISITS: readonly HistoryVisit[] = [];
/** The icons of what the map makes itself. */
const OWN_ICONS: Record<string, PlaceIcon> = { searches: "search", pins: "pin" };

/** When today began: read at each drawing, and once more when the day is over. */
function useToday(): number {
  const today = new Date().setHours(0, 0, 0, 0);
  const [, draw] = useState(today);
  useEffect(() => {
    const at = new Date(today);
    const next = new Date(at.getFullYear(), at.getMonth(), at.getDate() + 1).getTime();
    // A moment later, for a timer may come early.
    const timer = setTimeout(() => draw(next), next - Date.now() + 1000);
    return () => clearTimeout(timer);
  }, [today]);
  return today;
}

/** The stone `History`; `null` where nothing is kept. `go` leads to a visit through its row. */
export function useHistoryPlace(
  port: PlacesPort | undefined,
  drives: readonly DomainVm[] | undefined,
  go: RefObject<(visit: HistoryVisit, row: string) => void>,
): PlaceVm | null {
  const history = port?.history;
  const doc = useSyncExternalStore<HistoryDoc | null>(
    history?.doc.subscribe ?? NEVER,
    () => history?.doc.get() ?? null,
  );
  const feeds = useSyncExternalStore(
    port?.feeds.subscribe ?? NEVER,
    () => port?.feeds.get() ?? NO_FEEDS,
  );
  // By their words: a feed that says something new makes no row anew.
  const icons = JSON.stringify(feeds.map(({ id, icon }) => [id, icon]));
  const today = useToday();
  const visits = doc?.visits ?? NO_VISITS;
  const stone = useSyncExternalStore(FEATURE_STONE.subscribe, FEATURE_STONE.get);
  const rows = useMemo(() => {
    if (history === undefined || stone === null) return [];
    const icon = new Map<string, PlaceIcon>(JSON.parse(icons));
    return stone.historyRows({
      visits,
      today,
      driveOf: (link) => {
        const its = drives?.find(({ domain }) => link.startsWith(nodeLink(domain, "")));
        return its === undefined ? null : { domain: its.domain, server: its.server };
      },
      placeIcon: (id) => icon.get(id) ?? OWN_ICONS[id],
      go: (visit, row) => go.current(visit, row),
      remove: (atMs) => history.change({ kind: "remove", atMs }),
    });
  }, [history, stone, visits, today, icons, drives, go]);
  const empty = useMemo(() => {
    const ask = askingFirst(
      () => true,
      () => history?.change({ kind: "empty" }),
    );
    // Asked first, in the words of what goes here.
    return async () =>
      typeof (await ask(HISTORY_PLACE)) === "string"
        ? "This cannot be undone. Press Empty the history again to empty it."
        : null;
  }, [history]);
  return useMemo(
    () =>
      history === undefined ? null : historyPlace({ doc, rows, change: history.change, empty }),
    [history, doc, rows, empty],
  );
}

/** What stands in the river. */
export type Stood =
  | { at: "place"; id: string; title: string }
  /** `root`: the top of the map, where Home leads anyway. */
  | { at: "folder"; focus: string; link: string; title: string; root: boolean }
  | { at: "answer"; question: SearchQuestion; title: string };

function sameStood(a: Stood | null, b: Stood): boolean {
  if (a === null) return false;
  if (a.at === "place") return b.at === "place" && a.id === b.id;
  if (a.at === "folder") return b.at === "folder" && sameFocus(a.focus, b.focus);
  return b.at === "answer" && (a.question === b.question || asks(a.question) === asks(b.question));
}

/** What is kept of it, or `null`: the root and the history itself are not. */
function kept(stood: Stood): Visited | null {
  switch (stood.at) {
    case "place":
      return stood.id === HISTORY_PLACE ? null : { kind: "place", id: stood.id };
    case "folder":
      return stood.root ? null : { kind: "node", link: stood.link, folder: true };
    case "answer":
      return { kind: "search", question: stood.question };
  }
}

const logWrite = logFailure("journey.history.visit");

export interface VisitWriter {
  /** What stands now, `null` while that is on its way, and whether the search bar is `unfolded`. */
  stands(stood: Stood | null, unfolded: boolean): void;
  /** A file was opened. */
  opened(link: string, title: string): void;
}

/**
 * Writes where the person comes to and what they open. `came` holds how they came to what stands
 * (`Walk.came`), and is read once.
 *
 * While the search bar is unfolded what stands is held: words half typed are no visit. It is written
 * when the bar folds, or when they go on from it, before what they went to.
 */
export function visitWriter(
  history: HistoryPort | undefined,
  came: RefObject<Came | null>,
): VisitWriter {
  let last: Stood | null = null;
  let held: Stood | null = null;
  let at = 0;
  const write = (what: Visited | null, title: string) => {
    if (history === undefined || what === null || history.doc.get()?.off) return;
    // A visit is taken out by its moment, so no two share one.
    at = Math.max(Date.now(), at + 1);
    // What keeper answers may name what was visited: that is not for the log.
    const failed = () => logWrite(new Error("a visit was not written"));
    history.change({ kind: "visit", visit: { what, title, atMs: at } }).catch(failed);
  };
  const writeHeld = () => {
    const stood = held;
    held = null;
    if (stood !== null) write(kept(stood), stood.title);
  };
  return {
    stands(stood, unfolded) {
      if (stood === null) return;
      if (!sameStood(last, stood)) {
        const by = came.current;
        came.current = null;
        // Asked anew in the bar, one answer takes the other's place.
        const refined = by === null && last?.at === "answer" && stood.at === "answer";
        if (by === "going") writeHeld();
        held = by === "going" || refined ? stood : null;
        last = stood;
      }
      if (!unfolded) writeHeld();
    },
    opened(link, title) {
      writeHeld();
      write({ kind: "node", link, folder: false }, title);
    },
  };
}
