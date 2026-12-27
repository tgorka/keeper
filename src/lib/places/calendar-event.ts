/**
 * One event on the calendar's stone (D-69, E10-REQ-13 to E10-REQ-15): when and where it is, what came
 * of it — its recordings, pages and tasks — and the recordings of its time that are tied to nothing.
 *
 * {@link eventFace} is the whole of what the stone says, over plain values; {@link useEvent} asks for
 * them. Looking at an event reads and changes nothing: its node is made with its first tie, which is
 * a person's press or the rule by time (`use-meetings-by-time.ts`).
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  PlaceAct,
  PlaceFace,
  PlaceIcon,
  PlaceRow,
} from "@/components/graph-journey/places/contract";
import { coreClient } from "@/lib/core";
import type {
  CalendarEventTiesVm,
  CalendarOfferVm,
  CalendarTiedKind,
  CalendarTiedVm,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { nodeLink } from "@/lib/links/keeper-link";
import { onTied, tieTo, untie, type What } from "@/lib/meetings";
import { syncErrorMessage } from "@/lib/stores/sync";
import { NOTHING_TO_KEEP } from "@/lib/typed-fields";
import type { JoinedEvent } from "./calendar-days";
import type { EventHere } from "./calendar-open";

/** Something of the drive's graph that a person may tie to the event. */
export interface Found {
  node: string;
  title: string;
  /** The folder of the map it lies in. */
  in: string | null;
}

export interface EventState {
  of: EventHere;
  /** What is tied to it, once that was read. */
  ties: CalendarEventTiesVm | null;
  /** The event as the days have it: it is shown before its ties are read, and without them. */
  shown: JoinedEvent | null;
  /** Why its ties are not known. */
  failed: string | null;
  /** What the person is looking for, to tie it; `found` is `null` until something was. */
  asking: { text: string; found: readonly Found[] | "failed" | null } | null;
}

export interface EventGo {
  /** Back to the days. */
  back(): null;
  open(url: string): void;
  /** Ask what else belongs to the event. */
  ask(): null;
  change(text: string): void;
  cancel(): void;
  /** A sentence is a refusal. */
  tie(what: What): Promise<string | null>;
  untie(edge: string): Promise<string | null>;
}

const KINDS: Record<CalendarTiedKind, { icon: PlaceIcon; says: string }> = {
  recording: { icon: "mic", says: "Recording" },
  page: { icon: "file", says: "Page" },
  task: { icon: "check", says: "Task" },
  other: { icon: "bookmark", says: "On the map" },
};

const joined = (parts: (string | null | false | undefined)[]) => parts.filter(Boolean).join(", ");

function tiedRow({ of, ties }: EventState, tied: CalendarTiedVm, go: EventGo): PlaceRow {
  const { edge, node, title, kind, by_time, waiting } = tied;
  const at = of.at;
  return {
    id: `tied:${edge}`,
    title,
    // Whoever reads it knows that nobody said so.
    detail: joined([KINDS[kind].says, by_time && "tied by time", waiting && "waiting to sync"]),
    icon: KINDS[kind].icon,
    drive: at,
    target: { to: "node", link: nodeLink(at.domain, node) },
    acts:
      ties === null
        ? []
        : [
            {
              id: "untie",
              label: by_time ? "Not this meeting" : "Take away",
              icon: "conflict",
              off: waiting ? "This is not on the server yet: wait for it to sync." : null,
              run: () => go.untie(edge),
            },
          ],
  };
}

function offerRow({ of }: EventState, offer: CalendarOfferVm, go: EventGo): PlaceRow {
  const { entry, title, when, taken_away } = offer;
  const tie = () => go.tie({ entry });
  return {
    id: `offer:${entry}`,
    title,
    detail: `Recording of ${when}, ${taken_away ? "not of this meeting, you said" : "tied to nothing"}`,
    icon: "mic",
    drive: of.at,
    acts: [{ id: "tie", label: "This meeting", icon: "check", run: tie }],
  };
}

function foundRows({ of, ties, asking }: EventState, go: EventGo): PlaceRow[] {
  if (asking === null || asking.found === null || asking.found === "failed") return [];
  const held = new Set(ties?.tied.map(({ node }) => node));
  return asking.found
    .filter(({ node }) => !held.has(node))
    .map(({ node, title, in: folder }) => ({
      id: `found:${node}`,
      title,
      detail: folder,
      drive: of.at,
      acts: [
        { id: "tie", label: "Tie", icon: "check" as const, run: () => go.tie({ node }) },
      ] satisfies PlaceAct[],
    }));
}

/** What stands where the rows would while something is looked for. */
function nothingFound({ text, found }: NonNullable<EventState["asking"]>): string {
  if (found === "failed") return "This drive could not be searched.";
  if (text.trim() === "") return "Write a word of its title.";
  return found === null ? "Looking for it." : "Nothing in this drive is called so.";
}

/** The stone of one event. */
export function eventFace(state: EventState, go: EventGo): PlaceFace {
  const { of, ties, shown, failed, asking } = state;
  const event = ties?.event ?? shown;
  const lead =
    event == null
      ? "This event is not in the calendar on that day any more."
      : joined([
          event.title,
          event.status === "cancelled" && "cancelled",
          ties?.day,
          event.when,
          event.place,
        ]);
  if (asking !== null) {
    return {
      lead: `What belongs to ${event?.title ?? "this event"}?`,
      fields: [
        {
          id: "find",
          label: "A page or a task",
          value: asking.text,
          placeholder: `Its title, in ${of.at.domain}`,
          change: go.change,
          typed: NOTHING_TO_KEEP,
        },
      ],
      acts: [],
      cancel: go.cancel,
      rows: foundRows(state, go),
      empty: nothingFound(asking),
      links: [],
    };
  }
  const { url } = event ?? {};
  const acts: PlaceAct[] = [
    { id: "back", label: "All days", run: go.back },
    ...(url == null
      ? []
      : [
          {
            id: "open",
            label: "Open its page",
            icon: "arrow" as const,
            run: () => {
              go.open(url);
              return null;
            },
          },
        ]),
    ...(ties === null
      ? []
      : [
          {
            id: "ask",
            label: "Tie something",
            icon: "plus" as const,
            off: ties.untieable ?? null,
            run: go.ask,
          },
        ]),
  ];
  return {
    lead,
    acts,
    rows: [
      ...(ties?.tied ?? []).map((tied) => tiedRow(state, tied, go)),
      ...(ties?.offered ?? []).map((offer) => offerRow(state, offer, go)),
    ],
    empty:
      failed ??
      (ties === null ? "Reading what belongs to it." : "Nothing is tied to this event yet."),
    links: [],
  };
}

// ── What it reads ────────────────────────────────────────────────────────────────────────────

/** How long a person has stopped writing before the drive is searched. */
export const ASK_AFTER_MS = 250;
/** How many of what is found are listed. */
const LISTED = 12;

const log = logFailure("places.calendar.event");

/** What of `at`'s graph is called `text`. */
async function find(at: EventHere["at"], text: string): Promise<Found[]> {
  const { groups } = await coreClient().call("graph.find", { target: at, text, limit: LISTED });
  return groups.flatMap(({ hits, path }) =>
    hits.map(({ node }) => ({
      node: node.id,
      title: node.title,
      in: path[path.length - 1]?.title ?? null,
    })),
  );
}

/**
 * The state of the event `of`, read as it is opened, and again after a change and whenever `read`
 * moves; `null` while none is open. `events` are those of the days shown.
 */
export function useEvent(
  of: EventHere | null,
  events: readonly JoinedEvent[],
  read: number,
  go: Pick<EventGo, "back" | "open">,
): { state: EventState; go: EventGo } | null {
  const [answer, setAnswer] = useState<{
    of: EventHere;
    ties: CalendarEventTiesVm | null;
    failed: string | null;
  } | null>(null);
  const [asking, setAsking] = useState<EventState["asking"]>(null);
  const turn = useRef(0);

  const readTies = useCallback(async () => {
    turn.current += 1;
    const mine = turn.current;
    if (of === null) return;
    const said = await coreClient()
      .call("calendar.event", { target: of.at, event: of.event })
      .then(
        (ties) => ({ of, ties, failed: null }),
        (raw: unknown) => {
          log(raw);
          return { of, ties: null, failed: syncErrorMessage(raw, "This could not be read.") };
        },
      );
    if (mine !== turn.current) return;
    setAnswer((now) =>
      // What was read a moment ago is still true when the drive does not answer now.
      said.ties === null && now?.of === of && now.ties !== null ? now : said,
    );
  }, [of]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `read` moves when it is to be read again.
  useEffect(() => {
    void readTies();
    return () => {
      turn.current += 1;
    };
  }, [readTies, read]);
  // Tied or taken away here or in the list of recordings, or by time.
  useEffect(() => {
    if (of === null) return;
    return onTied((domain) => (domain === of.at.domain ? readTies() : undefined));
  }, [of, readTies]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: another event asks its own question.
  useEffect(() => setAsking(null), [of]);

  const text = asking?.text.trim() ?? "";
  useEffect(() => {
    if (of === null || text === "") return;
    let here = true;
    const say = (found: readonly Found[] | "failed") => {
      if (here) setAsking((now) => now && { ...now, found });
    };
    const timer = setTimeout(() => {
      find(of.at, text).then(say, (raw: unknown) => {
        log(raw);
        say("failed");
      });
    }, ASK_AFTER_MS);
    return () => {
      here = false;
      clearTimeout(timer);
    };
  }, [of, text]);

  return useMemo(() => {
    if (of === null) return null;
    const mine = answer?.of === of ? answer : null;
    const { folder, calendar, id } = of.event;
    const shown =
      events.find(
        (one) =>
          one.at.domain === of.at.domain &&
          one.folder === folder &&
          one.calendar === calendar &&
          one.id === id,
      ) ?? null;
    const after = async (changed: Promise<string | null>) => {
      const refused = await changed;
      if (refused === null) setAsking(null);
      // What is there now may say why.
      else await readTies();
      return refused;
    };
    return {
      state: { of, ties: mine?.ties ?? null, shown, failed: mine?.failed ?? null, asking },
      go: {
        ...go,
        ask: () => {
          setAsking({ text: "", found: null });
          return null;
        },
        change: (text) => setAsking((now) => now && { text, found: null }),
        cancel: () => setAsking(null),
        tie: (what) => after(tieTo(of.at, of.event, what)),
        untie: (edge) => after(untie(of.at, edge)),
      },
    };
  }, [of, answer, events, asking, readTies, go]);
}
