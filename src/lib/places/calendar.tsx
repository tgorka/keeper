/**
 * The calendar on the river map (D-62, graph-modules E10 S1): the events of every drive's calendars
 * by day, each with its drive's mark, on the drives' module `calendar`. A day leads to its journal
 * page (`calendar-day.ts`), and an event to what came of it (`calendar-event.ts`), which stands in the
 * place of the days while it is open (D-69).
 *
 * {@link calendarVm} is the whole of what the place says, over plain values. {@link CalendarPlace}
 * asks for the days, and only while a person can see the place. An event that is only looked at is no
 * node of the graph: what a person presses to write or to tie is all that changes something here.
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import type {
  PlaceAct,
  PlaceLink,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import type { CalendarResponse, CalendarSpan } from "@/lib/core/gen/operations";
import { logFailure, sayFailure } from "@/lib/failure";
import { openKeeperLink } from "@/lib/links/open-link";
import { type DrivePage, type PageGo, pageRows, usePages } from "./calendar-day";
import {
  type Asked,
  askDrives,
  calendarKey,
  type DriveDays,
  type JoinedEvent,
  joinDays,
} from "./calendar-days";
import { type EventGo, type EventState, eventFace, useEvent } from "./calendar-event";
import { type EventHere, openEvent, openedEventStore } from "./calendar-open";
import { CALENDAR_SIGN, loadingPlace } from "./later";
import { type NodeAt, stonesOf } from "./module-nodes";
import { publishPlace } from "./published";
import { useSeen } from "./views-here";

const ID = CALENDAR_SIGN.id;

export interface CalendarGo extends PageGo {
  show(asked: Asked): Promise<null>;
  /** Ask for the same days again. */
  again(): Promise<null>;
  open(url: string): void;
  /** Stand an event up in the place of the days. */
  event(of: EventHere): void;
}

export interface CalendarState {
  /** Its node in each drive that has one. */
  at: readonly NodeAt[];
  /** What each drive says of the days shown. */
  shown: readonly DriveDays[];
  /** What each says of today: `shown`, or the last answers that had it. */
  today: readonly DriveDays[];
  /** The journal's page of the day shown in each drive, where one day is shown. */
  pages?: readonly DrivePage[];
  /** The event that stands in the place of the days. */
  event?: { state: EventState; go: EventGo } | null;
  go: CalendarGo;
}

const SPANS: readonly (readonly [CalendarSpan, string])[] = [
  ["day", "Day"],
  ["week", "Week"],
  ["month", "Month"],
];
/** Of more days than this, those without an event are not listed. */
const WEEK = 7;

const counted = (n: number) => `${n.toLocaleString()} ${n === 1 ? "event" : "events"}`;

/** What a person answered, where it is not that they come. */
const ANSWERS: Record<CalendarResponse, string | null> = {
  accepted: null,
  needs_action: "no answer yet",
  declined: "declined",
  tentative: "maybe",
};

/** What an event's row says beside its title: when, where, and what is not as usual about it. */
function saysOf({ status, when, place, response, of }: JoinedEvent): string {
  const said = [
    status === "cancelled" ? "Cancelled" : null,
    when,
    place,
    status === "tentative" ? "tentative" : null,
    response == null ? null : ANSWERS[response],
    of,
  ];
  return said.filter((part) => part != null).join(", ");
}

function eventRow(event: JoinedEvent, date: string, go: CalendarGo): PlaceRow {
  const { at, folder, calendar, id, title } = event;
  return {
    // The same event is on several days, and several drives may give one id to theirs.
    id: `event:${date}/${at.domain}/${calendarKey(folder, calendar)}/${id}`,
    title,
    detail: saysOf(event),
    inset: true,
    drive: at,
    target: {
      to: "elsewhere",
      run: () => go.event({ at, event: { folder, calendar, id, on: date } }),
    },
  };
}

/**
 * The days, each with its events under it. Today says so in words, with an icon and in its own light.
 * One of several opens by itself; one alone has its journal before its events.
 */
function dayRows(
  shown: readonly DriveDays[],
  pages: readonly DrivePage[],
  go: CalendarGo,
): PlaceRow[] {
  const days = joinDays(shown);
  const listed = days.filter(
    ({ events, today }) => days.length <= WEEK || events.length > 0 || today,
  );
  return listed.flatMap(({ date, name, today, events }): PlaceRow[] => [
    {
      id: `day:${date}`,
      title: today ? `Today, ${name}` : name,
      detail: events.length === 0 ? "No events" : counted(events.length),
      ...(today ? { icon: "clock", tone: "live" } : {}),
      ...(days.length > 1
        ? { target: { to: "elsewhere", run: () => void go.show({ from: date }) } }
        : {}),
    },
    ...(days.length > 1 ? [] : pageRows(pages, go).map((row) => ({ ...row, inset: true }))),
    ...events.map((event) => eventRow(event, date, go)),
  ]);
}

/** What is late stands above the days, which are as old as that. */
const lateRows = (shown: readonly DriveDays[]): PlaceRow[] =>
  shown.flatMap(({ at, days }) =>
    (days?.late ?? []).map(
      ({ name, since }, n): PlaceRow => ({
        id: `late:${at.domain}/${n}`,
        title: name,
        detail: `Not fresh since ${since}`,
        icon: "warning",
        tone: "warn",
        drive: at,
      }),
    ),
  );

/** What could not be read: a drive, of which nobody knows then what it has, or one file of it. */
const unreadRows = (shown: readonly DriveDays[]): PlaceRow[] =>
  shown.flatMap((drive): PlaceRow[] => {
    const bad = { icon: "warning", tone: "warn", drive: drive.at } as const;
    if (drive.days !== null) {
      return drive.days.unread.map(({ path, sentence }) => ({
        id: `unread:${drive.at.domain}/${path}`,
        title: path,
        detail: sentence,
        ...bad,
      }));
    }
    return [
      {
        id: `failed:${drive.at.domain}`,
        title: `The calendars of ${drive.at.domain}`,
        detail: drive.failed,
        ...bad,
      },
    ];
  });

/** The calendars themselves, where they are kept. */
const linksOf = (shown: readonly DriveDays[], go: CalendarGo): PlaceLink[] =>
  shown.flatMap(({ at, days }) =>
    (days?.calendars ?? []).flatMap(({ folder, id, title, url }): PlaceLink[] =>
      url == null
        ? []
        : [
            {
              id: `calendar:${at.domain}/${calendarKey(folder, id)}`,
              verb: "Shows",
              title,
              icon: "clock",
              drive: at,
              target: { to: "elsewhere", run: () => go.open(url) },
            },
          ],
    ),
  );

function readingOf(today: readonly DriveDays[]): PlaceVm["reading"] {
  const events = joinDays(today).find((one) => one.today)?.events ?? [];
  const n = events.filter(({ status }) => status !== "cancelled").length;
  // Never "nothing" while something was not read.
  if (n === 0 && (today.length === 0 || unreadRows(today).length > 0)) {
    return { tone: "warn", text: "Not read", icon: "warning" };
  }
  return { tone: "quiet", text: n === 0 ? "Nothing today" : `${n} today`, icon: "clock" };
}

/** What the calendar is on the map now. */
export function calendarVm({ at, shown, today, pages, event, go }: CalendarState): PlaceVm {
  // Every drive was asked for the same days, so any answer names them and the way from them.
  const days = shown.find((drive) => drive.days !== null)?.days ?? null;
  const unread = unreadRows(shown);
  const again: PlaceAct = { id: "again", label: "Try again", icon: "sync", run: go.again };
  const place = {
    ...CALENDAR_SIGN,
    folders: stonesOf(at, []),
    reading: readingOf(today),
    ties: [],
  };
  if (event != null) return { ...place, face: eventFace(event.state, event.go) };
  if (days === null) {
    return {
      ...place,
      face: { acts: [again], rows: unread, links: [], empty: "The calendars could not be read." },
    };
  }
  const { ways, span = null } = days;
  const here = days.days.some((day) => day.today);
  // Today's own span is asked for by its name: past midnight it is another one.
  const spanOf = (wanted: CalendarSpan): Asked => (here ? { span: wanted } : ways[wanted]);
  return {
    ...place,
    face: {
      lead: days.title,
      choices: [
        {
          id: "span",
          label: "Show",
          value: span,
          options: SPANS.map(([id, label]) => ({ id, label })),
          choose: (id) => {
            const wanted = SPANS.find(([known]) => known === id)?.[0];
            if (wanted !== undefined) void go.show(spanOf(wanted));
          },
        },
      ],
      acts: [
        { id: "earlier", label: "Earlier", run: () => go.show(ways.earlier) },
        {
          id: "today",
          label: "Today",
          off: here ? "Today is among these days." : null,
          run: () => go.show(span === null ? ways.today : { span }),
        },
        { id: "later", label: "Later", run: () => go.show(ways.later) },
        ...(unread.length > 0 ? [again] : []),
      ],
      rows: [...lateRows(shown), ...dayRows(shown, pages ?? [], go), ...unread],
      links: linksOf(shown, go),
      empty: "No events in these days.",
    },
  };
}

// ── The feed ─────────────────────────────────────────────────────────────────────────────────

/** How often the days are asked for again while a person can see them. */
export const READ_AGAIN_MS = 5 * 60_000;
/** Sooner while a drive gave no answer or a calendar is late: what was missing may be here by then. */
export const SOON_MS = 60_000;
/** The least between two asks when the place comes in sight again. */
export const LOOK_AGAIN_MS = 10_000;
/** Narrower than this a window is a phone's, as keeper's own layout has it (`use-mobile.ts`). */
const PHONE = 768;

const open = (url: string) =>
  void openUrl(url).catch(sayFailure("calendar.open", "keeper couldn't open the event."));

const NOT_LISTED = "The page is not in this drive's files here yet.";
const follow = (link: string) =>
  void openKeeperLink(link).then((opened) => {
    if (!opened) sayFailure("calendar.page", NOT_LISTED)(new Error(NOT_LISTED));
  });

const back = () => {
  openEvent(null);
  return null;
};

const hasToday = (drives: readonly DriveDays[]) =>
  drives.some(({ days }) => days?.days.some(({ today }) => today));

/** The days asked for last, and what each drive answered; asked again while `seen`. */
function useDays(seen: boolean) {
  const [shown, setShown] = useState<readonly DriveDays[] | null>(null);
  const [today, setToday] = useState<readonly DriveDays[]>([]);
  /** Moves with each answer: what stands beside the days is read again with them. */
  const [read, setRead] = useState(0);
  const asked = useRef<Asked>({ span: window.innerWidth < PHONE ? "day" : "week" });
  const turn = useRef(0);
  const askedAt = useRef(Number.NEGATIVE_INFINITY);

  const show = useCallback(async (next: Asked): Promise<null> => {
    asked.current = next;
    askedAt.current = Date.now();
    turn.current += 1;
    const mine = turn.current;
    const failed = (raw: unknown): DriveDays[] => {
      logFailure("places.calendar")(raw);
      return [];
    };
    const answers = await askDrives(next).catch(failed);
    // Another span was asked for meanwhile, or the map is gone.
    if (mine !== turn.current) return null;
    setShown(answers);
    setRead((n) => n + 1);
    if (hasToday(answers)) {
      setToday(answers);
      return null;
    }
    const day = await askDrives({ span: "day" }).catch(failed);
    if (mine === turn.current) setToday(day);
    return null;
  }, []);
  const again = useCallback(() => show(asked.current), [show]);
  useEffect(
    () => () => {
      // What is under way counts no more, so whoever comes next asks again.
      turn.current += 1;
      askedAt.current = Number.NEGATIVE_INFINITY;
    },
    [],
  );

  useEffect(() => {
    if (seen && Date.now() - askedAt.current >= LOOK_AGAIN_MS) void again();
  }, [seen, again]);
  const everyMs = shown?.some(({ days }) => days === null || days.late.length > 0)
    ? SOON_MS
    : READ_AGAIN_MS;
  useEffect(() => {
    if (!seen) return;
    const timer = setInterval(again, everyMs);
    return () => clearInterval(timer);
  }, [seen, everyMs, again]);

  // Today ends: what stands under it is another day's from then on.
  const ends = Math.min(
    ...today.flatMap(({ days }) => (days === null ? [] : [days.today_ends_ms])),
  );
  useEffect(() => {
    if (!seen || !Number.isFinite(ends)) return;
    const timer = setTimeout(again, Math.max(LOOK_AGAIN_MS / 10, ends - Date.now()));
    return () => clearTimeout(timer);
  }, [seen, ends, again]);

  return { shown, today, read, show, again };
}

const OPENS = { back, open };

/** Publishes the calendar while the map is on screen and a drive here has a node of its module. */
export function CalendarPlace({ at }: Pick<NodeSlotProps, "at">) {
  // Its code stays once it came, and its nodes are looked for anew each time the map is opened.
  const here = at.length > 0;
  const seen = useSeen(ID);
  const { shown, today, read, show, again } = useDays(here && seen);
  const of = useStore(openedEventStore, (s) => s.of);
  const days = useMemo(() => joinDays(shown ?? []), [shown]);
  const events = useMemo(() => days.flatMap((day) => day.events), [days]);
  const event = useEvent(of, events, read, OPENS);
  // One day alone has its journal. A drive that gave no days is asked for its page all the same.
  const drives = useMemo(() => (shown ?? []).map((drive) => drive.at), [shown]);
  const { pages, write } = usePages(days.length === 1 ? days[0].date : null, drives, read);
  const vm = useMemo(() => {
    if (!here) return null;
    if (shown === null && event === null) {
      return { ...loadingPlace(CALENDAR_SIGN), folders: stonesOf(at, []) };
    }
    const go = { show, again, open, follow, write, event: openEvent };
    return calendarVm({ at, shown: shown ?? [], today, pages, event, go });
  }, [at, here, shown, today, pages, event, show, again, write]);
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
